//! zedTV in Rune: the desktop app's screens (glass sidebar with Keep watching, Movies and Shows homes, Library,
//! search, title pages, the player) drawn by Rune's GPU renderer, from the zedTV server's /api. The same code runs
//! natively on Windows and in the browser.

mod app_icon;
mod icons;
mod model;
#[cfg(engine)]
mod multiview;
mod nav_grid;
mod notices;
mod haptics;
mod held;
#[allow(dead_code)]
mod i18n;
#[allow(dead_code)]
mod i18n_store;
mod in_use;
mod net;
mod rooms;
mod sound;
pub mod prefs;
#[cfg(windows)]
mod video;
#[cfg(windows)]
mod tv_sound;
#[cfg(target_os = "android")]
#[path = "tv_sound_android.rs"]
mod tv_sound;
#[cfg(windows)]
mod disk_cache;
#[cfg(not(target_arch = "wasm32"))]
mod remote;
#[cfg(not(target_arch = "wasm32"))]
mod film;
#[cfg(not(target_arch = "wasm32"))]
mod live_store;
#[cfg(engine)]
mod backend;
#[cfg(target_os = "android")]
mod exo;
#[cfg(any(target_os = "macos", feature = "mpv"))]
mod mac;
#[cfg(all(target_os = "linux", feature = "mpv"))]
mod linux;
#[cfg(target_os = "android")]
pub mod android;
mod ui;
mod outside;
mod updates;
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
mod jump;
#[cfg(any(windows, test))]
mod telling;
mod small;
mod smtc;
mod found_subs;
mod ext;
mod subs;
#[cfg(windows)]
mod tray;
#[cfg(all(not(target_arch = "wasm32"), any(windows, test)))]
mod tray_gate;
#[cfg(all(windows, feature = "heapprof"))]
mod heapprof;
#[cfg(all(not(target_os = "android"), not(target_arch = "wasm32")))]
mod place;
mod components;
mod trace;
#[cfg(all(target_arch = "wasm32", feature = "demo"))]
mod demo;
#[cfg(not(target_arch = "wasm32"))]
mod startup;
#[cfg(target_arch = "wasm32")]
mod startup {
    pub fn begin() {}
    pub fn mark(_: &'static str) {}
    pub fn open() -> bool { false }
    pub fn opening(_: f64) -> bool { false }
    pub fn whole() {}
}
#[cfg(linked)]
mod devices;
mod recordings;

use haptics::Feel;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};

use rune::{App, AppHandle, AppSpec, Image, ImageCache, KeyEvent, Player, TextEdit, Titlebar, Tx, Waker};

pub use model::*;

/// What a search found (core's `/api/search/all`). Its films and shows are moved to `State::results`; the people come apart.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub struct Found {
    pub titles: Vec<Card>,
    pub games: Vec<ui::live::FoundGame>,
    pub channels: Vec<ui::live::FoundChannel>,
    pub people: Vec<Person>,
    /// Which kind is to be shown before which: "titles", "games", "channels".
    pub order: Vec<String>,
    /// Core hasn't sorted the channels yet, so there may be some.
    pub sorting: bool,
    /// Nothing has the words as they were typed: `titles` are what nearly does, if anything.
    pub guessed: bool,
    /// Of `titles` one by one: what each counts for besides how well its name fits. Only with the titles alone.
    pub weights: Vec<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dest { Home, Movies, Shows, Live, Library, Settings }

impl Dest {
    pub const ALL: [Dest; 5] = [Dest::Home, Dest::Movies, Dest::Shows, Dest::Live, Dest::Library];
    pub fn label(self) -> &'static str { match self { Dest::Home => crate::t!("Home"), Dest::Movies => crate::t!("Movies"), Dest::Shows => crate::t!("Shows"), Dest::Live => crate::t!("Live TV"), Dest::Library => crate::t!("Library"), Dest::Settings => crate::t!("Settings") } }
    /// The destination that shows the Live TV pages (sports content lives inside Live TV).
    pub fn is_live_page(self) -> bool { matches!(self, Dest::Live) }
    fn home(self) -> Option<usize> { self.home_index() }
    pub fn home_index(self) -> Option<usize> { match self { Dest::Movies => Some(0), Dest::Shows => Some(1), _ => None } }
}

/// How this launch was asked to open: `JASKTV_<name>` in the environment, or the website preview's address (demo.rs).
pub(crate) fn launch_option(name: &str) -> Option<String> {
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    return demo::option(name);
    #[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
    std::env::var(format!("JASKTV_{name}")).ok()
}

/// Temporary Phase-2 footprint diagnostic: the staged launch stage, read once. `JASKTV_STAGE`
/// (`a`..`h`, case-insensitive; on Android also the `debug.jasktv.stage` system property, env
/// first); unset or anything else is `h`, the stock app. The stages launch the app fresh with
/// increasing parts switched on (A: empty window, B: static theme page, C: static Home, D: C +
/// foreground artwork, E: networking without artwork, F: embedded core without its catalogue,
/// G: F + catalogue, H: stock) so memory can be measured per layer. Remove once measured.
pub fn stage() -> char {
    static STAGE: std::sync::OnceLock<char> = std::sync::OnceLock::new();
    *STAGE.get_or_init(|| {
        #[cfg(not(target_arch = "wasm32"))]
        let raw = {
            let env = std::env::var("JASKTV_STAGE").ok().filter(|v| !v.trim().is_empty());
            #[cfg(target_os = "android")]
            let env = env.or_else(|| crate::android::system_property("debug.jasktv.stage"));
            env
        };
        #[cfg(target_arch = "wasm32")]
        let raw: Option<String> = None;
        match raw.and_then(|v| v.trim().chars().next()) {
            Some(c @ 'a'..='h') => c,
            Some(c @ 'A'..='H') => c.to_ascii_lowercase(),
            _ => 'h',
        }
    })
}

/// Stages whose client never loads data or spawns poll timers (C/D static pages; F/G keep the
/// same static client so only the embedded core's catalogue differs between them).
pub(crate) fn stage_static_client() -> bool { matches!(stage(), 'c' | 'd' | 'f' | 'g') }

/// Whether the frozen diagnostic poll still ticks the hold-Up machine: stage C only
/// (the credential-free static fixture), so the gesture is exercisable on desktop
/// without thawing any other frozen-stage work. All other frozen stages (and stock
/// `h`, which polls normally anyway) return false here.
fn stage_ticks_up_hold(stage: char) -> bool { stage == 'c' }

/// Stages with artwork off: no image requests or decodes at all (the placeholder shows).
/// D is the exception (foreground artwork on); H is stock.
pub(crate) fn stage_art_off() -> bool { matches!(stage(), 'a' | 'b' | 'c' | 'e' | 'f' | 'g') }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonalCollection { Watching, Watchlist }

impl PersonalCollection {
    pub fn label(self) -> &'static str { match self { Self::Watching => crate::t!("Continue watching"), Self::Watchlist => crate::t!("Your watchlist") } }
}

/// A title page, with what the server says about it once it arrives.
#[derive(Clone)]
pub struct Open {
    pub card: Card,
    pub page: Option<TitlePage>,
    pub season: i64,
    /// Show only downloaded episodes in the Episodes list (title page).
    pub downloaded_only: bool,
    pub guide: Vec<GuideEpisode>,
    /// It was shown before TMDB's details of it were there: what they may add over other things keeps its room.
    pub late: bool,
    sources: Option<SourcesSheet>,
    /// A cast or crew member's page in place of a title: their TMDB id and, once loaded, what TMDB has on them.
    pub person: Option<(i64, Option<PersonPage>)>,
}

/// The sheet belongs to this visit to the title. None for the episode means a film.
#[derive(Clone, Copy)]
struct SourcesSheet {
    episode: Option<(i64, i64)>,
    expanded: bool,
}

/// Windows plays directly with FFmpeg. Server streams report time relative to their start offset.
/// Core's figures for the torrent that is playing (`/api/torrent/stats`), asked while Stream info is open.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct TorrentStats {
    pub found: bool,
    pub name: Option<String>,
    pub peers: Option<u64>,
    pub known: Option<u64>,
    pub speed: Option<f64>,
    pub size: Option<u64>,
    pub have: Option<u64>,
    pub ahead: Option<u64>,
}

/// The stats panel's measurements, sampled once a second while playing.
#[derive(Default)]
pub struct StreamStats {
    #[cfg(engine)] pub last: backend::Reading,
    pub at: f64,
    /// (bytes, video seconds read) points while reading moves forward, for the stream's own bitrate.
    pub media: std::collections::VecDeque<(i64, f64)>,
    /// (wall seconds, bytes), for the download rate.
    pub wall: std::collections::VecDeque<(f64, i64)>,
    pub drops: std::collections::VecDeque<u64>,
    pub history: std::collections::VecDeque<f32>,
    /// Disk-cache lead in seconds over the last minute (sampled with the bitrate history).
    pub disk_hist: std::collections::VecDeque<f32>,
    /// Download rate per sample, paired index-for-index with `history` for the histogram.
    pub down_hist: std::collections::VecDeque<f32>,
    pub bitrate: f32,
    pub download: f32,
    pub recent_drops: u64,
    /// The torrent's own figures, while Stream info is open for one.
    pub torrent: Option<TorrentStats>,
    pub torrent_at: f64,
    pub torrent_pending: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlayerMenu { Tracks, Subtitles, FindSubtitles, Speed, Volume }

/// Chunked immutable mono s16 samples. Snapshots share the full chunks (only a partial tail
/// chunk is copied), so incrementally growing tap/PCM buffers never clone their prefix on the
/// UI thread; queued uploads and analysis read the shared chunks on their own thread.
#[derive(Clone, Default)]
pub struct SampleBuf {
    chunks: Vec<std::sync::Arc<[i16]>>,
    tail: Vec<i16>,
    len: usize,
}

#[allow(dead_code)]
impl SampleBuf {
    fn len(&self) -> usize { self.len }

    fn clear(&mut self) {
        self.chunks.clear();
        self.tail.clear();
        self.len = 0;
    }

    fn extend_from_slice(&mut self, samples: &[i16]) {
        const CHUNK: usize = 16_384;
        if samples.is_empty() { return; }
        self.len += samples.len();
        let mut rest = samples;
        if !self.tail.is_empty() {
            let take = (CHUNK - self.tail.len()).min(rest.len());
            self.tail.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.tail.len() == CHUNK {
                let tail = std::mem::take(&mut self.tail);
                self.chunks.push(std::sync::Arc::from(tail));
            }
        }
        while rest.len() >= CHUNK {
            let (piece, after) = rest.split_at(CHUNK);
            self.chunks.push(std::sync::Arc::from(piece));
            rest = after;
        }
        if !rest.is_empty() { self.tail.extend_from_slice(rest); }
    }

    fn snapshot(&self) -> SampleBuf { self.clone() }

    fn chunks(&self) -> impl Iterator<Item = &[i16]> + '_ {
        self.chunks.iter().map(|c| &c[..]).chain(std::iter::once(self.tail.as_slice()).filter(|s| !s.is_empty()))
    }
}

/// Whether filling a screen of one shape with a picture of another takes off no more than an eighth of it: a film on a phone on
/// its side, but not a broadcast, whose scores stand near its edges.
fn only_edges_lost(screen: f32, picture: f32) -> bool { (screen / picture).min(picture / screen) >= 0.875 }

/// One Multiview pane's backend, shared by the pane and the single `Play` while it is the chosen one: a chosen
/// change rebinds `State::play` to another pane without handing the engine to a second owner. The engine keeps one
/// `NativeSurface`; proxies share a clone of it (Rune surfaces are reference counted), so any draw sees the same frames.
#[cfg(engine)]
struct SharedBackend {
    inner: std::rc::Rc<Box<dyn backend::Backend>>,
    surface: rune::NativeSurface,
}

#[cfg(engine)]
impl SharedBackend {
    fn new(inner: std::rc::Rc<Box<dyn backend::Backend>>) -> Self {
        let surface = inner.surface().clone();
        Self { inner, surface }
    }
    fn boxed(inner: &std::rc::Rc<Box<dyn backend::Backend>>) -> Box<dyn backend::Backend> {
        Box::new(Self::new(inner.clone()))
    }
}

#[cfg(engine)]
impl backend::Backend for SharedBackend {
    fn surface(&self) -> &rune::NativeSurface { &self.surface }
    fn shown_aspect(&self) -> Option<f32> { self.inner.shown_aspect() }
    fn overlay(&self) -> bool { self.inner.overlay() }
    fn engine_unsupported(&self) -> bool { self.inner.engine_unsupported() }
    fn picture_aspect(&self) -> Option<f32> { self.inner.picture_aspect() }
    fn set_fill(&self, fill: bool) { self.inner.set_fill(fill) }
    fn failed(&self) -> Option<String> { self.inner.failed() }
    fn loading(&self) -> bool { self.inner.loading() }
    fn open_timed_out(&self) -> bool { self.inner.open_timed_out() }
    fn stalled(&self) -> bool { self.inner.stalled() }
    fn ended(&self) -> bool { self.inner.ended() }
    fn held(&self) -> Option<(f64, f64)> { self.inner.held() }
    fn black(&self) -> bool { self.inner.black() }
    fn playing(&self) -> bool { self.inner.playing() }
    fn going(&self) -> bool { self.inner.going() }
    fn time(&self) -> f64 { self.inner.time() }
    fn checkpoint(&self) -> f64 { self.inner.checkpoint() }
    fn skips(&self) -> (Option<[f64; 2]>, Option<[f64; 2]>) { self.inner.skips() }
    fn tap_state(&self) -> (u32, u64, u64, f64) { self.inner.tap_state() }
    fn tap_read(&self, from: u64, max: usize) -> Vec<i16> { self.inner.tap_read(from, max) }
    fn tap32_read(&self, from: u64, max: usize) -> Vec<i16> { self.inner.tap32_read(from, max) }
    fn duration(&self) -> f64 { self.inner.duration() }
    fn speed(&self) -> f64 { self.inner.speed() }
    fn set_playing(&self, play: bool) { self.inner.set_playing(play) }
    fn seek(&self, to: f64) { self.inner.seek(to) }
    fn set_speed(&self, speed: f64) { self.inner.set_speed(speed) }
    fn volume_max(&self) -> f32 { self.inner.volume_max() }
    fn set_volume(&self, volume: f32) { self.inner.set_volume(volume) }
    fn set_audible(&self, on: bool, volume: f32) { self.inner.set_audible(on, volume) }
    fn set_memory(&self, memory: (u32, u32)) { self.inner.set_memory(memory) }
    fn tracks(&self) -> std::sync::Arc<[backend::Track]> { self.inner.tracks() }
    fn audio_track(&self) -> i32 { self.inner.audio_track() }
    fn select_audio(&self, index: i32) { self.inner.select_audio(index) }
    fn subtitle_track(&self) -> i32 { self.inner.subtitle_track() }
    fn select_subtitle(&self, index: i32) { self.inner.select_subtitle(index) }
    fn subtitles(&self, at: f64) -> crate::subs::Subtitles { self.inner.subtitles(at) }
    fn subtitles_change(&self, at: f64) -> Option<f64> { self.inner.subtitles_change(at) }
    fn set_subtitles(&self, how: crate::subs::How) { self.inner.set_subtitles(how) }
    fn frame_aspect(&self) -> Option<f32> { self.inner.frame_aspect() }
    fn badge(&self) -> Option<String> { self.inner.badge() }
    fn reading(&self) -> Option<backend::Reading> { self.inner.reading() }
    fn facts(&self, fps: f64) -> Vec<(&'static str, String)> { self.inner.facts(fps) }
}

/// A pane slot's lane and the one backend it owns, keyed by pane id. Lanes are freed when a pane closes so a later
/// pane can reuse them without waiting on the closed player's old lease.
#[cfg(engine)]
struct Lane {
    lane: u8,
    shared: std::rc::Rc<Box<dyn backend::Backend>>,
}
/// A pane's own retry and save bookkeeping, kept apart from `play` so a pane that is not chosen still reconnects and
/// saves its place.
#[cfg(engine)]
#[derive(Default, Clone)]
struct PaneBook {
    recovery_tries: u32,
    busy_tries: u32,
    recovered_at: f64,
    retry_at: f64,
    refused_at: f64,
    gave_up: bool,
    has_played: bool,
    stuck_at: Option<f64>,
    saved_at: f64,
    last_saved: Option<(i64, i64)>,
    playing: bool,
}
/// What one pane's backend said when a poll began, read once and used for both its state and its recovery.
#[cfg(engine)]
struct PaneObs {
    playing: bool,
    loading: bool,
    failed: Option<String>,
    ended: bool,
    timed_out: bool,
    stalled: bool,
    checkpoint: f64,
}

#[cfg(engine)]
fn pane_obs(p: &multiview::Pane) -> PaneObs {
    let v = &*p.video;
    PaneObs {
        playing: v.playing(), loading: v.loading(), failed: v.failed(), ended: v.ended(),
        timed_out: v.open_timed_out(), stalled: v.stalled(), checkpoint: v.checkpoint(),
    }
}
/// Test hooks: claims answered without the network, mock pane backends, and where sessions ended or positions went.
#[cfg(all(engine, test))]
thread_local! {
    static TEST_CLAIM: std::cell::RefCell<Option<Result<multiview::Claimed, String>>> = std::cell::RefCell::new(None);
    static TEST_BACKENDS: std::cell::RefCell<std::collections::VecDeque<Box<dyn backend::Backend>>> = std::cell::RefCell::new(std::collections::VecDeque::new());
    static TEST_ENDED: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    static TEST_POSITIONS: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    static TEST_URLS: std::cell::RefCell<Vec<(u8, String)>> = std::cell::RefCell::new(Vec::new());
    static TEST_LOGIN_STOP: std::cell::RefCell<Option<Result<serde_json::Value, String>>> = std::cell::RefCell::new(None);
    static TEST_STOPPED: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    static TEST_FAULTS: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
}

#[cfg(all(engine, test))]
fn test_claim_reply(reply: Result<multiview::Claimed, String>) { TEST_CLAIM.with(|c| *c.borrow_mut() = Some(reply)); }
#[cfg(all(engine, test))]
fn test_backend(b: Box<dyn backend::Backend>) { TEST_BACKENDS.with(|q| q.borrow_mut().push_back(b)); }
#[cfg(all(engine, test))]
fn test_take_ended() -> Vec<String> { TEST_ENDED.with(|v| std::mem::take(&mut *v.borrow_mut())) }
#[cfg(all(engine, test))]
fn test_take_positions() -> Vec<String> { TEST_POSITIONS.with(|v| std::mem::take(&mut *v.borrow_mut())) }
#[cfg(all(engine, test))]
fn test_take_urls() -> Vec<(u8, String)> { TEST_URLS.with(|v| std::mem::take(&mut *v.borrow_mut())) }
#[cfg(all(engine, test))]
fn test_claim_pending() -> bool { TEST_CLAIM.with(|c| c.borrow().is_some()) }
#[cfg(all(engine, test))]
fn test_clear_claim() { TEST_CLAIM.with(|c| *c.borrow_mut() = None); }
#[cfg(all(engine, test))]
fn test_login_stop_reply(reply: Result<serde_json::Value, String>) { TEST_LOGIN_STOP.with(|c| *c.borrow_mut() = Some(reply)); }
#[cfg(all(engine, test))]
fn test_take_stopped() -> Vec<String> { TEST_STOPPED.with(|v| std::mem::take(&mut *v.borrow_mut())) }
#[cfg(all(engine, test))]
fn test_take_faults() -> Vec<String> { TEST_FAULTS.with(|v| std::mem::take(&mut *v.borrow_mut())) }

/// The state a pane is in from what its engine says now.
#[cfg(engine)]
fn pane_state(v: &dyn backend::Backend) -> multiview::PaneState {
    if v.engine_unsupported() {
        multiview::PaneState::Unsupported
    } else if let Some(why) = v.failed() {
        multiview::PaneState::Failed(why)
    } else if v.loading() {
        multiview::PaneState::Opening
    } else {
        multiview::PaneState::Playing
    }
}

/// What a stalled film from home can offer: a smaller copy that fits the line, or saving this one for later.
#[derive(Clone, Default)]
pub struct SlowOffer {
    pub smaller: Option<model::Source>,
    pub save: Option<model::Source>,
}

pub struct Play {
    /// When Play was pressed (wall clock, ms), for the log's "first picture".
    pressed: i64,
    pub volume: f32,
    pub muted: bool,
    pub fill: bool,
    /// Nobody has said, so it fills where that loses little (`filled`).
    pub fill_auto: bool,
    /// Whether the picture filled the screen when it was last drawn, and what the engine was last told of it.
    pub drawn_filled: std::cell::Cell<bool>,
    pub told_filled: Option<bool>,
    /// Opening a menu leaves Stream info visible if it was already open.
    pub player_menu: Option<PlayerMenu>,
    /// The stats panel (the quality badge opens it) is open.
    pub stats_open: bool,
    /// Phone player: the bottom "More" sheet (secondary controls) is open.
    pub player_more: bool,
    /// Live TV's list of streams is open over it (`ui::live::streams`).
    pub streams_open: bool,
    /// Core has been told what this live stream is, or that it wouldn't open.
    pub stream_noted: bool,
    /// Why there's nothing to see on a live stream, for its record ("clip", "black").
    pub nothing: &'static str,
    /// Of a live stream: when its record was last added to, and how often it stopped for more to arrive since.
    kept_at: f64,
    stops: u32,
    was_stalled: bool,
    /// Of a live stream: how far ahead of the clock it plays when nobody has gone back in it ([`Play::live_span`]).
    lead: f64,
    /// Once-a-second stream samples: the latest, the stream's own bitrate over the last minute (Mb/s), download rate.
    pub stream: StreamStats,
    /// Whether the controls showed at the last poll, so hiding them fades (a poll's commit otherwise snaps).
    pub was_shown: bool,
    /// What the last redraw showed while paused (time in quarter seconds, seconds read ahead), so a paused player
    /// redraws only when one of them changes.
    pub drawn: Option<(i64, i64)>,
    /// Whether the skip pill (intro/credits/next) was active at the last poll, so the exo
    /// overlay-hidden redraw suppression can still redraw on its transitions (see poll).
    pub skip_shown: bool,
    #[cfg(engine)]
    drawn_subtitle: subs::Subtitles,
    /// How much of the foot of the screen was kept from subtitles when it was last drawn, as a part of its height.
    pub subtitle_clear: std::cell::Cell<f32>,
    /// Subtitles from outside the film.
    pub(crate) found: found_subs::Found,
    /// Keep the last paused server picture until the replacement stream is ready.
    pub previous: Option<Player>,
    pub opened: bool,
    /// Another of the account's devices has the stream.
    pub in_use: in_use::InUse,
    /// The provider refuses it, and nobody of ours is why.
    pub waits: Option<in_use::Waiting>,
    /// When (poll clock) it last did.
    pub refused_at: f64,
    /// A live stream that is open but not playing, since when; and whether this one ever did.
    pub stuck_at: Option<f64>,
    pub has_played: bool,
    /// It's sent, and this device can't play it: the player said so, or it never began. Another device may.
    pub unplayable: bool,
    pub player: Option<Player>,
    pub item: Playing,
    pub queue: Vec<Playing>,
    pub offset: f64,
    /// Seconds from FFmpeg or the server probe.
    pub duration: f64,
    pub saved_at: f64,
    /// Last position confirmed by playback; survives a failed decoder or reopening the stream.
    pub checkpoint: f64,
    pub last_saved: Option<(i64, i64)>,
    /// Fingerprint tap state: samples pulled per tap generation, the head/tail segment buffers being
    /// collected from decoded playback audio, and when core's detected ranges were last asked for.
    pub tap_gen: u32,
    pub tap_pts: f64,
    pub tap_from: u64,
    pub head_buf: SampleBuf,
    /// Media PTS of `head_buf[0]` (the first sample actually captured, after any discarded
    /// first samples) — the offset its prints are anchored to.
    pub head_from: f64,
    /// Same, for the 32 kHz head buffer (its discarded count differs from the 8 kHz one).
    pub head32_from: f64,
    pub head_done: bool,
    pub head_uploaded: bool,
    /// Head samples already sent in incremental prints uploads (partial heads land during
    /// playback, so a later seek/quit cannot lose the intro).
    pub head_sent: usize,
    pub tail_buf: SampleBuf,
    /// Tail samples already submitted for incremental fingerprint comparison.
    pub tail_sent: usize,
    /// Media PTS of `tail_buf[0]`; `tail32_from` is the same for the 32 kHz tail buffer.
    pub tail_from: f64,
    pub tail32_from: f64,
    pub tail_active: bool,
    pub tail_done: bool,
    pub tap32_from: u64,
    pub head32_buf: SampleBuf,
    pub tail32_buf: SampleBuf,
    pub pcm_head_done: bool,
    pub pcm_head_uploaded: bool,
    pub pcm_tail_done: bool,
    /// 32 kHz samples already sent in incremental PCM uploads (the classifier then proposes ranges
    /// during playback, not only once a whole 600s/360s segment has played).
    pub pcm_head_sent: usize,
    pub pcm_tail_sent: usize,
    pub skips_checked_at: f64,
    pub intro_provisional: bool,
    pub credits_provisional: bool,
    /// Live matching: reference intro/credits frames from core, and this play's own prints so far.
    pub intro_ref: std::sync::Arc<[u32]>,
    pub credits_ref: std::sync::Arc<[u32]>,
    #[cfg(engine)]
    head_match: LiveMatcher,
    #[cfg(engine)]
    tail_match: LiveMatcher,
    was_playing: bool,
    #[cfg(engine)]
    recovery_tries: u32,
    /// When the last of them was (on `clock`).
    #[cfg(engine)]
    recovered_at: f64,
    #[cfg(engine)]
    pause_after_recovery: bool,
    /// Controls show until this time (on the poll clock); moving the pointer brings them back.
    pub shown_until: f64,
    /// TV: controls were raised with Up/Down and stay until Back hides them.
    pub controls_pinned: bool,
    /// TV: Back hid the controls even while paused; Up/Down or OK brings them back.
    pub tv_controls_hidden: bool,
    /// Where the seek bar is being dragged to.
    pub scrub: Option<f64>,
    /// The fraction of the seek bar under the pointer, for its time tooltip.
    pub hover_at: Option<f32>,
    pub error: Option<String>,
    /// Play was pressed while in the error state: poll retries playback (toggle can't reach State).
    pub retry_requested: bool,
    /// When (poll clock) a busy-provider error retries itself; 0: manual only.
    pub retry_at: f64,
    /// On Windows, the platform's engine plays the file itself (backend.rs; FFmpeg there); None once it fell back to
    /// the server's remuxed stream (`player`), which restarts at every seek. The browser always uses that stream.
    #[cfg(engine)]
    pub video: Option<Box<dyn backend::Backend>>,
    /// Times direct play was tried again after the provider said it was busy (a 5xx: its connection limit).
    #[cfg(engine)]
    pub busy_tries: u32,
    /// Source keys already tried (and left busy) this play, for auto-fallback; cleared only
    /// once this source is actually playing (a first picture during a recovery doesn't count).
    pub tried_sources: Vec<String>,
    /// The copy that played before this one was picked, for when this one can't be had.
    pub back_to: Option<String>,
    /// Sources opened by itself, as the provider kept refusing: it closes again when the film starts after all.
    pub offered: bool,
    /// A busy exhaustion asked poll to fetch sources for auto-fallback.
    pub fallback_requested: bool,
    /// An add-on's film: which of its copies is on, by its own key, where core said.
    pub copy: Option<String>,
    /// What to say of that copy, and until when (poll clock).
    pub note: Option<(String, f64)>,
    /// Core is finding the next copy.
    pub finding: bool,
    /// Copies given up on since one played well.
    copy_tries: u32,
    copy_asked: bool,
    copy_played: bool,
    /// The line-to-home notice has been given once this play.
    pub slow_seen: bool,
    /// The quiet line over the picture while a film from home is stalled on a slow line.
    pub slow_line: Option<SlowOffer>,
}

/// Whether keyboard focus sitting on `key` must keep the TV player controls mounted:
/// the transport controls and the slow-line actions (ui.rs player view keys). Pointer-shown controls
/// expire after 3s (`shown_until`) even while D-pad focus rests on one, unmounting it
/// and losing focus — poll pins `controls_pinned` while this holds (TV only, and
/// never over an explicit Back-hide). The skip pill is excluded: it is designed to
/// work over hidden controls.
fn player_focus_keeps_controls(key: Option<&str>) -> bool {
    matches!(key, Some(
        "pause" | "rewind" | "forward" | "seek" | "volume-slider" | "speed" | "sleep"
        | "player-next" | "player-mute" | "player-live" | "player-start"
        | "player-back" | "player-devices" | "player-room" | "player-sources" | "player-streams" | "player-on-now" | "player-episodes"
        | "player-tracks" | "player-pip" | "quality" | "retry-playback" | "in-use-leave" | "in-use-take" | "stream-info" | "player-more" | "player-aspect"
        | "player-fullscreen" | "away-smaller" | "away-save"
    ))
}

#[cfg(all(test, not(engine)))]
thread_local! { pub(crate) static HELD: std::cell::Cell<Option<(f64, f64)>> = const { std::cell::Cell::new(None) }; }

/// Tests without an engine say when the player is waiting for more of its stream.
#[cfg(test)]
thread_local! { pub(crate) static STALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

/// What a stalled film from home can offer: a smaller copy that fits the line, else saving this one for later.
fn slow_offer(p: &Play, sources: Option<&(String, model::Sources)>, lines: &[ui::downloads::AwayLine]) -> Option<SlowOffer> {
    if p.is_live() || p.is_past() { return None; }
    let bps = lines.iter().filter_map(|l| l.bps).filter(|b| b.is_finite() && *b > 0.0).fold(None::<f64>, |m, b| Some(m.map_or(b, |x| x.max(b))))?;
    let key = p.copy.as_deref().unwrap_or(p.item.media_key.as_str());
    let rows = sources.map(|(_, l)| l.sources.as_slice()).unwrap_or(&[]);
    let playing = rows.iter().find(|x| x.key.as_str() == key);
    let home = match playing {
        Some(x) => x.home && !x.here,
        None => key.starts_with("own:") || key.starts_with("tor|"),
    };
    if !home { return None; }
    let seconds = if p.duration > 0.0 { p.duration } else { playing.and_then(|x| x.probe.as_ref().map(|q| q.duration)).filter(|d| *d > 0.0).unwrap_or(0.0) };
    let size = playing.and_then(|x| x.size.filter(|s| *s > 0.0).or_else(|| x.probe.as_ref().and_then(|q| q.size).filter(|s| *s > 0.0)));
    let Some(size) = size else { return None };
    if !(seconds > 0.0) || !(size * 8.0 / seconds > bps) { return None; }
    let smaller = rows.iter().filter(|x| x.key.as_str() != key).find(|x| {
        let s = x.size.filter(|s| *s > 0.0).or_else(|| x.probe.as_ref().and_then(|q| q.size).filter(|s| *s > 0.0));
        s.is_some_and(|s| s * 8.0 / seconds <= bps)
    }).cloned();
    let save = if smaller.is_none() {
        Some(playing.cloned().unwrap_or_else(|| model::Source { key: key.to_string(), version: p.item.title.clone(), ..Default::default() }))
    } else { None };
    Some(SlowOffer { smaller, save })
}

/// Shows the slow-line offer once per play while stalled, and clears it when playback moves again.
fn slow_line_check(p: &mut Play, sources: Option<&(String, model::Sources)>, lines: &[ui::downloads::AwayLine]) -> bool {
    if p.stalled() {
        if p.slow_seen {
            // The line gone or no longer too slow clears the old notice without saying it again this play.
            if p.slow_line.is_some() && slow_offer(p, sources, lines).is_none() {
                p.slow_line = None;
                return true;
            }
            return false;
        }
        let Some(offer) = slow_offer(p, sources, lines) else { return false; };
        p.slow_seen = true;
        p.slow_line = Some(offer);
        true
    } else if p.slow_line.take().is_some() {
        true
    } else {
        false
    }
}

impl Play {
    fn is_live(&self) -> bool { self.item.media_key.starts_with("live|") }
    /// It failed, and isn't asked for again by itself.
    pub fn gave_up(&self) -> bool { self.error.is_some() && self.retry_at == 0.0 }
    /// A past programme from a channel's catch-up: it seeks like a film, but there's nothing to resume or save.
    pub fn is_past(&self) -> bool { self.item.media_key.starts_with("past|") }

    /// Inside a detected credits range. Marker only, no heuristics: no marker means not in credits,
    /// however near the end we are — this is what decides an episode is finished.
    pub fn in_credits(&self, at: f64) -> bool {
        !self.is_live() && self.item.credits.is_some_and(|r| at >= r[0] && at < r[1])
    }

    /// Effective Stream-info state: a stale `stats_open` without an engine video panel can
    /// never latch a modal trap or keep sampling. Used by panels_open, poll and ui alike.
    pub(crate) fn stats_open_active(&self) -> bool {
        #[cfg(engine)]
        { self.stats_open && self.video.is_some() }
        #[cfg(not(engine))]
        { false }
    }

    fn panels_open(&self) -> bool {
        self.player_menu.is_some() || self.stats_open_active() || self.player_more || self.streams_open
    }

    fn close_panels(&mut self) {
        self.player_menu = None;
        self.stats_open = false;
        self.player_more = false;
        self.streams_open = false;
    }

    fn toggle_menu(&mut self, menu: PlayerMenu) {
        self.player_menu = (self.player_menu != Some(menu)).then_some(menu);
    }

    pub fn time(&self) -> f64 {
        #[cfg(engine)]
        if let Some(v) = &self.video { return v.time(); }
        if self.error.is_some() { return self.checkpoint; }
        self.offset + self.player.as_ref().map(|p| p.time()).unwrap_or(0.0)
    }
    /// Width over height of the picture, once known.
    fn picture_aspect(&self) -> Option<f32> {
        #[cfg(engine)]
        if let Some(v) = &self.video { return v.shown_aspect().or_else(|| v.picture_aspect()); }
        self.player.as_ref()?.natural_size().filter(|s| s.0 > 0 && s.1 > 0).map(|(w, h)| w as f32 / h as f32)
    }

    /// Whether the picture fills a screen of that size: as chosen, or on a phone where only its edges are lost.
    pub fn filled(&self, w: f32, h: f32) -> bool {
        self.fill || (self.fill_auto && ui::phone_layout() && !ui::on_tv() && self.picture_aspect().is_some_and(|a| only_edges_lost(w / h.max(1.0), a)))
    }

    /// Someone chooses between the whole picture and a full screen, for this and what's played next.
    pub fn set_filled(&mut self, fill: bool, prefs: &mut prefs::Prefs) {
        (self.fill, self.fill_auto) = (fill, false);
        (prefs.fill, prefs.fill_chosen) = (fill, true);
        prefs.save();
    }

    /// A live stream that can be gone back in: from when it's held, and when it is live (seconds, as [`Play::time`]). None
    /// for one with nothing behind it yet.
    pub fn live_span(&self, clock: f64) -> Option<(f64, f64)> {
        #[cfg(engine)]
        if let Some(v) = self.video.as_ref().filter(|_| self.is_live() && self.opened && self.error.is_none()) {
            let (from, to) = v.held()?;
            // Where it would be now if it had only been watched: right at the newest it would stop at every piece.
            let edge = (self.lead + clock).min(to - 0.5).max(self.time());
            return (edge - from >= 5.0).then_some((from, edge));
        }
        #[cfg(all(test, not(engine)))]
        if let Some(span) = HELD.get().filter(|_| self.is_live() && self.opened) { return Some(span); }
        let _ = clock;
        None
    }
    /// How many seconds behind live it is, when that's worth saying.
    pub fn behind(&self, clock: f64) -> Option<f64> { self.live_span(clock).map(|(_, edge)| edge - self.time()).filter(|b| *b >= 4.0) }

    /// The controls show while paused, for 3 s after the pointer moves, and while scrubbing or a menu is open.
    pub fn controls_shown(&self, clock: f64, playing: bool) -> bool {
        // An open panel (or a scrub) must never sit over hidden controls: its focus would be
        // dead and the panel unmounted by the hidden early-return in the player view.
        // Keep this ahead of the small-window gate so shrinking while a panel is open
        // leaves its controls mounted and its Escape/close handling reachable.
        if self.panels_open() || self.scrub.is_some() { return true; }
        if !crate::ui::player_window_fits() { return false; }
        if self.tv_controls_hidden { return false; }
        !playing || clock < self.shown_until || self.controls_pinned
    }

    pub fn playing(&self) -> bool {
        #[cfg(engine)]
        if let Some(v) = &self.video { return v.playing(); }
        self.player.as_ref().is_some_and(|p| p.is_playing())
    }
    pub fn speed_now(&self) -> f64 {
        #[cfg(engine)]
        if let Some(v) = &self.video { return v.speed(); }
        1.0
    }
    /// It plays, or is about to go on by itself.
    pub fn going(&self) -> bool {
        #[cfg(engine)]
        if let Some(v) = &self.video { return v.going(); }
        self.playing()
    }
    pub fn toggle(&mut self) {
        // In the error state there is no engine to toggle: Play means retry (poll acts on it).
        if self.error.is_some() { self.retry_requested = true; self.retry_at = 0.0; return; }
        #[cfg(engine)]
        if let Some(v) = &self.video {
            if v.ended() && !self.is_live() { v.seek(0.0); v.set_playing(true); } else { v.set_playing(!v.playing()); }
            return;
        }
        if let Some(p) = &self.player { if p.is_playing() { p.pause(); } else { p.play(); } }
    }
    /// The volume ceiling of the active backend (1.0 on Android ExoPlayer, 2.0 on
    /// Windows FFmpeg and the browser player): persisted volume and every adjust
    /// path clamp to it, so the slider never promises boost the engine drops.
    pub(crate) fn volume_max(&self) -> f32 {
        #[cfg(engine)]
        if let Some(v) = &self.video {
            let max = v.volume_max();
            if max.is_finite() && max > 0.0 { return max; }
        }
        2.0
    }

    pub fn adjust_volume(&mut self, delta: Option<f32>) {
        if let Some(by) = delta {
            self.volume = (self.volume + by).clamp(0.0, self.volume_max());
            self.muted = false;
        } else { self.muted = !self.muted; }
        self.apply_volume();
    }

    fn apply_volume(&self) {
        #[cfg(engine)]
        if let Some(v) = &self.video { v.set_volume(if self.muted { 0.0 } else { self.volume }); }
        if let Some(pl) = &self.player { pl.set_volume(self.volume); pl.set_muted(self.muted); }
    }

    /// Only before the file's first picture.
    /// Whether it's a Stremio add-on's, which has more copies of it.
    pub fn from_addon(&self) -> bool { self.item.media_key.starts_with("add|") }

    pub fn loading(&self) -> bool {
        #[cfg(engine)]
        if let Some(v) = &self.video { return !self.opened && v.loading(); }
        !self.opened && self.player.as_ref().is_none_or(|pl| matches!(pl.state(), rune::PlayerState::Loading))
    }

    /// Stopped mid-film waiting for more of it: the ring turns over the picture.
    pub fn stalled(&self) -> bool {
        #[cfg(test)]
        if STALLED.get() { return self.opened && self.error.is_none(); }
        #[cfg(engine)]
        if let Some(v) = &self.video { return self.opened && self.error.is_none() && v.stalled(); }
        false
    }
}

/// Whether the core this app runs is in the account, from its /health: the sign-in screen shows until it is.
#[derive(Clone, Default, serde::Deserialize, PartialEq)]
pub struct Account {
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub account_message: String,
    #[serde(default)]
    pub pairing: Option<Pairing>,
}

/// Someone signing in to this account on another device: its name, and three numbers, one of which it's showing.
#[derive(Clone, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct Ask { pub code: String, pub name: String, pub choices: Vec<String>, /** When the other device stops waiting, in ms. */ pub until: f64 }

/// What the core is doing in the background (`/api/syncing`).
#[derive(Clone, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct Syncing {
    pub jobs: Vec<SyncJob>,
    /// This device signed in moments ago and is still getting its library.
    pub settling: bool,
    /// It had one, from a day ago or more.
    pub late: bool,
    /// The account has nothing to watch from. None until that's known.
    pub bare: Option<bool>,
}

#[derive(Clone, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct SyncJob { pub title: String, pub from: String, pub detail: String, pub progress: Option<f64>, pub seconds: u64 }

impl Syncing {
    pub fn busy(&self) -> bool { self.settling || !self.jobs.is_empty() }
}

/// Signing in from the phone, as a TV does: the code to enter (or the QR to scan) and what the phone should show.
#[derive(Clone, Default, serde::Deserialize, PartialEq)]
pub struct Pairing {
    pub code: String,
    pub fingerprint: String,
    /// What the QR code opens: the account server's page, with this device's code and key.
    #[serde(default)]
    pub link: String,
    /// The QR code, one string per row, '1' for a dark module.
    #[serde(default)]
    pub qr: Vec<String>,
}

pub(crate) const HERO_INTERVAL: f64 = 32.0;
/// The banner that isn't of a home's: the free titles', on Home and Movies with nothing added (ui/discovery.rs).
pub(crate) const FREE_HERO: usize = 2;

/// Minimum spacing between accepted fresh TV browsing arrow taps (~12.5 moves/s max), so
/// focus/growth animation can land between steps. Held repeats are exempt: `tv_arrow_gate`
/// throttles them on the faster 0.16s → 0.06s ramp instead, so a held key can outrun this floor.
pub(crate) const MIN_TV_ARROW_STEP: f64 = 0.08;

/// Hold-ring head rotation (radians) for a 0..1 hold progress: clamped, not-a-number reads 0.
/// Published into `State.tv_hold_progress` for `live_rotation` (see `ui/tv.rs`).
fn hold_progress_angle(progress: f32) -> f32 {
    let p = if progress.is_nan() { 0.0 } else { progress.clamp(0.0, 1.0) };
    p * std::f32::consts::TAU
}

/// TV top-bar opacity target: 1.0 while search/a menu/nav focus is engaged (the
/// caller decides `engaged`), else a smoothstep dim from 1.0 at scroll 0 to 0.55 by
/// ~96pt of scroll. Element opacity only — the TV bar draws no backing shade/strip
/// behind its row. Phone/touch headers never dim; desktop browse fades only its
/// title block via `desktop_header_title_opacity_target`.
fn header_opacity_target(scroll_y: f32, engaged: bool) -> f32 {
    if engaged { return 1.0; }
    let t = (scroll_y / 96.0).clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    (1.0 - 0.45 * smooth).clamp(0.55, 1.0)
}

/// Desktop browse header title/content opacity: 1.0 at the top of the page, fading
/// smoothly all the way to 0.0 by ~96pt of downward scroll. Only the destination
/// title/back block binds this; the desktop search field and right-side circle
/// actions stay visible. Desktop only: TV uses `header_opacity_target` for its bar,
/// and phone/touch headers never dim.
fn desktop_header_title_opacity_target(scroll_y: f32) -> f32 {
    let t = (scroll_y / 96.0).clamp(0.0, 1.0);
    if t >= 1.0 { return 0.0; }
    let smooth = t * t * (3.0 - 2.0 * t);
    let alpha = 1.0 - smooth;
    // Snap the last sub-0.1% to exact 0: Rune gates focus on opacity > 0.0 (hits at
    // <= 0.001), so a lingering tiny value would leave the invisible title focusable.
    if alpha <= 0.001 { 0.0 } else { alpha }
}

/// How far down a Live TV page its title is gone from the desktop header and its tabs go to its place. They go all the way:
/// a page that scrolls only a little would leave them between the two.
const LIVE_TITLE_GONE: f32 = 28.0;

/// Per-layout `desktop_header_opacity` / `desktop_header_title_opacity` targets: TV and phone/touch keep both at 1.0
/// (phone/touch headers never dim or isolate). On desktop the title/back block fades right out as the page scrolls, and
/// search and the circle beside it dim as TV's bar does, unless the search box is in use (`engaged`).
fn desktop_header_targets(tv: bool, phone: bool, scroll_y: f32, engaged: bool) -> (f32, f32) {
    if tv || phone { (1.0, 1.0) } else { (header_opacity_target(scroll_y, engaged), desktop_header_title_opacity_target(scroll_y)) }
}

/// How long a QR scan waits without camera permission before giving up: the Android
/// permission dialog may be open (and the user deciding) for much of this window, so
/// it must far outlast the old 3 s abort. The scan's total budget stays 45 s.
pub(crate) const QR_PERMISSION_GRACE_SECS: f64 = 30.0;
/// Total in-flight QR scan budget before the scan times out on its own.
pub(crate) const QR_SCAN_TIMEOUT_SECS: f64 = 45.0;

/// Whether a no-permission QR scan has outlived the permission-dialog grace period.
/// Only the Android scan poll calls it, so it is dead code on other platforms.
#[allow(dead_code)]
fn qr_permission_timed_out(elapsed: f64) -> bool { elapsed > QR_PERMISSION_GRACE_SECS }

/// Whether a sign-in code staged while signed out (scan/open-link) should be checked
/// automatically the moment this device joins the account: a real signed-out ->
/// signed-in transition, no approval already pending, and a complete 8-character
/// code in the approve field (counted the way `approve_pair_check` reads it).
fn auto_approve_staged(was_in_account: bool, in_account: bool, staged_code: &str, has_pending: bool) -> bool {
    !was_in_account
        && in_account
        && !has_pending
        && staged_code.chars().filter(|c| c.is_alphanumeric()).count() == 8
}

/// Post-sign-in catch-up window length: after the transition into the account,
/// the client keeps re-asking for the account's playlists/settings/library/home
/// at the waiting cadence until this passes (a provider copy takes minutes),
/// instead of trusting the one load fired at the transition, which races core's
/// first account catch-up and can come back with the pre-sign-in empty lists —
/// kept forever by the poll's narrower re-ask gates. The window ends early once
/// the account's content has actually landed ([account_sync_settled]).
pub(crate) const ACCOUNT_SYNC_SECS: f64 = 300.0;

/// The page an account is made on, from this device's pairing link when it has one. Not that link itself: a phone with this
/// app opens it here instead of in a browser.
fn sign_up_page(pairing: Option<&str>) -> String {
    match pairing.and_then(|l| l.split_once("/pair#")) {
        // "here": it's this device's own browser, so the page can lead back to the app.
        Some((server, device)) => format!("{server}/join#{device}&here=1"),
        None => format!("https://{}", net::SIGN_UP_AT),
    }
}

/// Why core didn't do what was asked, if it didn't, through the caller's translated template.
fn refusal(r: Result<serde_json::Value, String>, say: impl Fn(&str) -> String) -> Option<String> {
    match r {
        Ok(v) => v["error"].as_str().map(&say),
        Err(e) => Some(say(&e)),
    }
}

/// Whether a link is the account server's `/open`, which only means "open zedTV".
fn just_opens(link: &str) -> bool {
    let rest = link.split_once("://").map_or("", |(_, rest)| rest);
    rest.split(['?', '#']).next().and_then(|r| r.split_once('/')).is_some_and(|(_, path)| path == "open")
}

/// The code in an invitation's link: one that a signed-in device shows for another to use.
fn invitation(link: &str) -> Option<String> {
    let code: String = link.split_once("#invite=")?.1.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    (code.len() == 8).then_some(code)
}

/// Whether this /health answer is the transition into the account: the account
/// state was already known (not first discovery), was not signed in, and now is.
/// First discovery (startup against an already-signed-in core) is not a
/// transition: the setup loads already asked, and re-asking would double them.
fn sign_in_transition(had_account: bool, was_in_account: bool, in_account: bool) -> bool {
    had_account && !was_in_account && in_account
}

/// Whether an open catch-up window has settled: signed in, playlists present,
/// the current home ready with content (`home_ready` is true when not on a home
/// page), and the library loaded. An account with no playlists never settles
/// here — the window's deadline bounds it instead.
fn account_sync_settled(in_account: bool, playlists_nonempty: bool, home_ready: bool, library_loaded: bool) -> bool {
    in_account && playlists_nonempty && home_ready && library_loaded
}

/// Whether a `/api/home/<kind>` answer may still be applied (§9.2): it must be the
/// latest ask for its Home (`request` still equals the current counter, so any newer
/// ask superseded it, however the payloads compare) and it must have been asked under
/// the current account/server scope (`epoch` unchanged since the ask).
fn home_response_fresh(request: u64, current_request: u64, epoch: u64, current_epoch: u64) -> bool {
    request == current_request && epoch == current_epoch
}

/// Whether a /health reply belongs to the latest `check_account` ask. An older answer
/// (overlapping poll, or one started before sign-out / `reload_all` re-asked) must not
/// apply: it could restore the previous account status without an epoch bump.
fn account_response_fresh(request: u64, current_request: u64) -> bool {
    request == current_request
}

/// How long a Home ask suppresses poll retries without a callback. Covers one native
/// 30 s request timeout with margin, so a lost callback cannot wedge the Home poll.
const HOME_REQUEST_LEASE_SECS: f64 = 60.0;

/// Latest outstanding ask per Home: request generation, account/server epoch, and the
/// logical-clock deadline after which poll may re-ask even if its callback never runs.
#[derive(Clone, Copy, Debug, PartialEq)]
struct HomeAsk {
    request: u64,
    epoch: u64,
    expires_at: f64,
}

fn home_ask_in_scope(in_flight: Option<HomeAsk>, epoch: u64) -> bool {
    in_flight.is_some_and(|ask| ask.epoch == epoch)
}

/// Polls join the latest outstanding ask in this scope rather than superseding it, until
/// its lease expires. Explicit refreshes still issue a new ask and replace this token.
fn home_poll_in_flight(in_flight: Option<HomeAsk>, epoch: u64, now: f64) -> bool {
    home_ask_in_scope(in_flight, epoch) && in_flight.is_some_and(|ask| now < ask.expires_at)
}

/// An older completion must not clear a newer ask, even across account/server changes.
fn finish_home_request(in_flight: &mut Option<HomeAsk>, request: u64, epoch: u64) {
    if let Some(ask) = *in_flight {
        if ask.request == request && ask.epoch == epoch { *in_flight = None; }
    }
}

/// Whether a `/health` answer changed the account/server scope rather than only status
/// text: `account_message` and pairing-code/QR refreshes within the same status are benign
/// and must not churn Homes or bump the epoch.
fn account_identity_changed(previous: Option<&str>, current: &str) -> bool {
    previous.is_some_and(|old| old != current)
}

/// Clear Homes completed or asked under the previous account scope, plus their in-flight
/// tokens and stale flags, so old-scope content is not left visible and late callbacks can
/// neither block nor clear replacements.
/// A profile being made (no `id`) or changed.
pub struct ProfileEdit { pub id: Option<String>, pub name: rune::TextEdit, pub colour: usize, pub note: Option<String>, pub busy: bool, /// Deleting it has been pressed once.
    pub sure: bool }
impl ProfileEdit {
    pub fn new(of: Option<&model::Profile>, colour: usize) -> Self {
        ProfileEdit { id: of.map(|p| p.id.clone()), name: rune::TextEdit::new(of.map_or("", |p| &p.name)), colour: of.map_or(colour, |p| p.colour), note: None, busy: false, sure: false }
    }
}

fn invalidate_home_scope<T>(
    in_flight: &mut [Option<HomeAsk>; 2],
    homes: &mut [Option<T>; 2],
    stale_homes: &mut [bool; 2],
) {
    *in_flight = [None, None];
    *homes = [None, None];
    *stale_homes = [false, false];
}

/// Both Homes need replacement after a known identity change unless the join/transition
/// branches already reload both once (avoiding duplicate asks).
fn homes_to_replace_after_account_change(
    identity_changed: bool, joined: bool, transitioned: bool,
) -> [bool; 2] {
    let replace = identity_changed && !joined && !transitioned;
    [replace, replace]
}

/// Visit order for the async startup cached-view preload (`None` = library): the current
/// route's compact home first (the startup Home route has none, so the library leads),
/// then personal content, then the other home.
fn preload_order(route_home: Option<usize>) -> Vec<Option<usize>> {
    let mut order: Vec<Option<usize>> = Vec::with_capacity(3);
    if let Some(i) = route_home { order.push(Some(i)); }
    order.push(None);
    for i in 0..2 { if route_home != Some(i) { order.push(Some(i)); } }
    order
}

/// How long arrived artwork and ratings wait to be shown together (see `Images::redraw_soon`).
const ART_REDRAW: f64 = 0.1;
/// How long after a remote press the page has come to rest, near enough (Rune's `GLIDE` is 0.32 s).
const GLIDE_REST: f64 = 0.4;

/// Hold duration before a held Up on TV jumps focus to the top navigation bar.
pub(crate) const TV_UP_HOLD: f64 = 0.45;

/// State of the hold-Up-to-nav gesture (see `on_key`/`on_key_up_inner` and the jump
/// branch in `poll_inner`): one explicit machine instead of an arm timestamp plus a
/// latch boolean that other paths could clear mid-hold.
///
/// - `Tracking`: a fresh Up keydown was seen while browsing (Settings included); it
///   already stepped exactly once at keydown (fresh Up bypasses the tap floor — see
///   `up_fresh_bypasses_gate`). Repeats are swallowed, so holding Up never iterates
///   up row by row; poll jumps once at `TV_UP_HOLD`.
/// - `Jumped`: the threshold jump fired (focus to the top stop — the destination's
///   nav stop, or a title page's Back button where no nav bar is mounted — page
///   scrolled to top). Repeats stay swallowed and the release moves nothing until
///   key-up or an explicit cancel (other key, pointer, route/modal change).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum TvUpHold {
    #[default]
    Idle,
    Tracking { started: f64 },
    Jumped,
}

/// What poll must do with a `TvUpHold` on this tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpHoldAction { None, Jump, Cancel }

/// One poll tick of the hold-Up machine: blocked (player/modal/title route took
/// over) or already on the jump's target stop cancels a pending jump; reaching
/// `TV_UP_HOLD` while tracking fires exactly one jump; a fired jump stays latched
/// until release/cancel. A first step that landed on a *different* nav stop is
/// deliberately not `at_target`: tracking continues so the threshold jump still
/// focuses the current route's own nav stop (e.g. Settings Up from its first stop
/// spatially lands on the Library tab first, then must settle on `nav-settings`).
fn up_hold_poll_step(state: TvUpHold, now: f64, blocked: bool, at_target: bool) -> (TvUpHold, UpHoldAction) {
    match state {
        TvUpHold::Idle => (TvUpHold::Idle, UpHoldAction::None),
        TvUpHold::Jumped => {
            if blocked { (TvUpHold::Idle, UpHoldAction::Cancel) } else { (TvUpHold::Jumped, UpHoldAction::None) }
        }
        TvUpHold::Tracking { started } => {
            if blocked || at_target {
                (TvUpHold::Idle, UpHoldAction::Cancel)
            } else if now >= started + TV_UP_HOLD {
                (TvUpHold::Jumped, UpHoldAction::Jump)
            } else {
                (TvUpHold::Tracking { started }, UpHoldAction::None)
            }
        }
    }
}

/// Whether further Up key events belong to a hold already in flight (tracking toward
/// the jump, or latched after it): repeats — and bounce keydowns — are swallowed whole.
fn up_hold_swallows(state: TvUpHold) -> bool {
    matches!(state, TvUpHold::Tracking { .. } | TvUpHold::Jumped)
}

/// Whether a fresh physical Up keydown bypasses the tap floor (`MIN_TV_ARROW_STEP`)
/// and steps exactly once immediately: only the keydown that arms the hold (idle —
/// repeats in flight are swallowed earlier, bounce keydowns included — not blocked,
/// not already on a top stop, not a repeat). Every other fresh Up (modals/sheets,
/// top stops) keeps the normal gate below. No queued synthetic key is ever sent:
/// `Tx::send_key` enqueues a keydown only, with no paired keyup and no way to tell it
/// apart from a physical key, so synthesis could arm a hold with no release coming
/// (spurious jump) — bypassing the floor at the physical keydown itself removes the
/// whole ambiguity class.
fn up_fresh_bypasses_gate(state: TvUpHold, repeat: bool, blocked: bool, on_top_stop: bool) -> bool {
    state == TvUpHold::Idle && !repeat && !blocked && !on_top_stop
}

/// What an Up release does, by hold state. The arming keydown already took the tap's
/// single step, so any tracked/post-jump release is simply swallowed — nothing is
/// ever synthesized on release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpHoldRelease { Passthrough, Swallow }

/// Whether `key` is a top stop the hold-Up jump targets: a TV nav-bar stop, or a
/// title/person page's Back button (the nav bar itself is not mounted over a title
/// page — ui.rs mounts it only with no title open — so `title-back` is its top stop).
fn up_at_top_stop(key: Option<&str>) -> bool {
    // Exact TV bar stops (ui/tv.rs `STOPS`, mirrored by ui.rs `is_tv_nav_focus`),
    // plus the title page's Back stop. A `nav-` prefix match is wrong: `nav-sounds`
    // is a Settings toggle, and `nav-search-close` is a phone's header button, never
    // mounted in the TV bar.
    matches!(key, Some("nav-0" | "nav-1" | "nav-2" | "nav-3" | "nav-4" | "nav-search" | "nav-syncing" | "nav-devices" | "nav-downloads" | "nav-settings" | "title-back"))
}

/// How long a pending top-crossing intent stays attributable to the tap that created
/// it, on the logical clock. It is consumed by the next poll in normal flow (gate
/// wake is 16 ms), so 1 s is generous headroom that still bounds the stale window:
/// an intent older than this is dropped, never acted on.
const UP_FLAG_GRACE_SECS: f64 = 1.0;

fn up_flag_fresh(set_at: f64, now: f64) -> bool {
    let elapsed = now - set_at;
    (0.0..=UP_FLAG_GRACE_SECS).contains(&elapsed)
}

/// The scroller lib must take to the top itself when an accepted Up crosses from
/// content to a top stop, where the ui.rs focus-exit hook does not: title-back
/// landings (not nav stops for the hook) scroll `"page"`, and Live landings on nav
/// (hook-skipped: Live owns its axes) scroll whichever part of it scrolls (`live`): its guide
/// grid (`live-grid`, y only, the time offset is kept), a tab's shelves (`live-rows`) or `"page"`. Ordinary browse
/// nav landings return `None` — the hook owns that instant scroll, exactly once.
fn up_crossing_top(prev: Option<&str>, now: Option<&str>, pending: bool, live: Option<&'static str>) -> Option<&'static str> {
    if !pending { return None; }
    match now {
        Some("title-back") if !up_at_top_stop(prev) => Some("page"),
        Some(k) if k != "title-back" && up_at_top_stop(Some(k)) && !up_at_top_stop(prev) => {
            live
        }
        _ => None,
    }
}

/// Takes a top-reset scroller fully to the top. Vertical page scrollers glide
/// smoothly with no two-viewport pre-jump (`scroll_to_glide` still jumps directly
/// under reduced motion / `Tx::instant` — Rune `tx/scroll.rs`); the Live guide
/// grid stays an instant y-only `scroll_to_y`, because the glide API sets both
/// axes and the grid's horizontal time offset (`live.x`, private to `ui::live`)
/// must be preserved — a glide there would need a UI-side accessor for x first.
fn scroll_page_top(tx: &mut Tx, scroller: &str) {
    if scroller == "live-grid" {
        tx.scroll_to_y(scroller, 0.0);
    } else {
        tx.scroll_to_glide(scroller, 0.0, 0.0, rune::ScrollGlide::new().pre_jump(false));
    }
}

/// How long after TV title/person entry poll may still upgrade focus from the
/// always-mounted Back stop to the route's sensible default, once page data lands.
const TITLE_FOCUS_UPGRADE_SECS: f64 = 5.0;

/// Whether poll should upgrade title-entry focus from the entry stop to the route's
/// sensible default now: entry is recent, page data has landed, the user has not
/// touched anything since entry, and focus is still exactly on the entry stop.
fn title_entry_upgrade(entry_at: Option<f64>, touched: bool, focused: Option<&str>, stop: &str, ready: bool, now: f64) -> bool {
    entry_at.is_some_and(|at| {
        let elapsed = now - at;
        !touched && ready && focused == Some(stop) && (0.0..=TITLE_FOCUS_UPGRADE_SECS).contains(&elapsed)
    })
}

/// The stop title/person entry focuses immediately (see `open_card`): the Back
/// circle where one is mounted — `title-back` on TV, `back` on Android/phone
/// layouts (ui.rs mounts it for open titles there) — else, on normal desktop
/// where no Back circle is mounted over a title, the sidebar's current-destination
/// stop (`nav-{i}`, always mounted on desktop), a sensible visible fallback that
/// directional Down leaves into the page. Desktop chrome itself is unchanged.
fn title_entry_stop_key(s: &State) -> String {
    if ui::on_tv() {
        "title-back".to_string()
    } else if cfg!(target_os = "android") || ui::forced_phone() {
        "back".to_string()
    } else {
        State::dest_nav_key(s.dest)
    }
}

fn up_hold_on_release(state: TvUpHold) -> (TvUpHold, UpHoldRelease) {
    match state {
        TvUpHold::Idle => (TvUpHold::Idle, UpHoldRelease::Passthrough),
        TvUpHold::Tracking { .. } | TvUpHold::Jumped => (TvUpHold::Idle, UpHoldRelease::Swallow),
    }
}


/// Elapsed hold before the progress ring appears: keyboard OK from ~0.22s, pointer/touch
/// from ~0.25s. The action itself still fires at 0.55s; the later display threshold stops
/// an ordinary ~80–150ms press/click flashing the ring.
pub(crate) const TV_OK_HOLD_RING_AT: f64 = 0.22;
pub(crate) const TV_POINTER_HOLD_RING_AT: f64 = 0.25;

/// One row of the TV long-press/context menu. The data carries what the action needs; the
/// menu is rebuilt from these on every frame while open.
#[derive(Clone)]
pub enum TvContextAction {
    // Card/Watching ride in Rc shares: `set_card_context` runs on every TV focus gain, so
    // owning clones there (several Card + Watching deep clones per arrow move) churned the
    // allocator on the focus path. Activation clones once, on the rare menu pick.
    OpenTitle(std::rc::Rc<Card>),
    ResumeWatching(std::rc::Rc<Watching>),
    ToggleWatchlist(std::rc::Rc<Card>),
    RemoveWatching(std::rc::Rc<Watching>),
    /// Open the title page if needed, then the show overview or per-episode source sheet.
    OpenSources { card: std::rc::Rc<Card>, episode: Option<(i64, i64)> },
    /// A library title's files, and what they're taken for.
    Files(std::rc::Rc<Card>),
    /// Open the per-episode source sheet on the already-open title.
    TitleEpisodeSources { season: i64, episode: i64 },
    /// Queue core's default copy for an episode from the show overview.
    QuickDownloadEpisode { season: i64, episode: i64 },
    /// Fetch the show overview silently and queue the default copy for an episode.
    QuickDownloadTitleEpisode { card: std::rc::Rc<Card>, season: i64, episode: i64 },
    /// Say that something was seen to the end, or take that back.
    Watched(std::rc::Rc<Mark>),
    /// Live TV: list these streams. Alone, it's done at once rather than offered in a menu.
    LiveStreams(std::rc::Rc<ui::live::Offer>),
    /// Live TV: watch one of the TV page's channels (its key).
    LiveChannel(String),
    /// Live TV: a programme from its start, from the channel's catch-up. `key`: the stream that has it.
    LivePast { title: String, channel: String, key: String, start: i64, end: i64 },
    /// Live TV: set or take back a programme's reminder.
    LiveRemind(std::rc::Rc<prefs::Reminder>),
}

/// How core names a title whose score it is asked for: "show:123".
fn score_key((show, id): (bool, i64)) -> String { format!("{}:{id}", if show { "show" } else { "movie" }) }

/// What is marked as watched (or, not `on`, as unwatched): of `card` an episode, a season, or all of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark { pub card: std::rc::Rc<Card>, pub season: Option<i64>, pub episode: Option<i64>, pub on: bool }

impl Mark {
    pub fn words(&self) -> String {
        match (self.season, self.episode) {
            (Some(s), Some(e)) => {
                if self.on {
                    crate::tf!("app.markEpisodeWatched", "season" => s, "episode" => e)
                } else {
                    crate::tf!("app.markEpisodeUnwatched", "season" => s, "episode" => e)
                }
            }
            (Some(_), None) => if self.on { crate::t!("app.markSeasonWatched") } else { crate::t!("app.markSeasonUnwatched") }.to_owned(),
            _ if self.card.show => if self.on { crate::t!("app.markShowWatched") } else { crate::t!("app.markShowUnwatched") }.to_owned(),
            _ => if self.on { crate::t!("app.markWatched") } else { crate::t!("app.markUnwatched") }.to_owned(),
        }
    }
}

/// The context attached to a focused control. Long-pressing OK or pressing Menu opens it as
/// `tv_context` only while that same key is still focused.
#[derive(Clone)]
pub struct TvFocusContext {
    pub key: String,
    pub title: String,
    pub subtitle: String,
    pub actions: Vec<TvContextAction>,
}

/// The open TV context menu.
#[derive(Clone)]
pub struct TvContext {
    pub title: String,
    pub subtitle: String,
    pub actions: Vec<TvContextAction>,
    /// Focused key that opened the menu (the originating card/episode): closing the menu
    /// restores focus here, never to a menu action key (`ctx-0`).
    pub trigger: String,
    /// Where the pointer opened it, on a computer: the menu hangs there. None: from the keyboard, under its card.
    pub at: Option<[f32; 2]>,
}

pub struct State {
    live: ui::live::Guide,
    #[cfg(linked)]
    pub(crate) devices: devices::Devices,
    pub handle: AppHandle<State>,
    /// Core's sign-in: None until it answers.
    pub account: Option<Account>,
    pub account_at: f64,
    /// Deadline (on `clock`) of the post-sign-in catch-up window: while open,
    /// the poll re-asks playlists/settings/library at the waiting cadence (see
    /// [ACCOUNT_SYNC_SECS]). 0: no window open.
    account_sync_until: f64,
    pub syncing: Syncing,
    pub syncing_open: bool,
    syncing_at: f64,
    /// Logged in since the app opened, and nothing chosen or found to watch from since.
    pub(crate) just_joined: bool,
    syncing_asked: bool,
    pub sign_in_note: Option<String>,
    /// The sign-up page was opened in a browser, and lets this device in when it's done.
    pub(crate) sign_up_open: bool,
    /// The sign-in page was opened on purpose (welcome / Settings); signing in is optional, never a gate.
    pub show_sign_in: bool,
    /// A /pair link opened with the app (Android App Link / incoming URL) waiting for the account
    /// status before it becomes the question on Settings → Account & devices.
    pending_open_url: Option<String>,
    /// The playlists core holds, for Settings (once asked).
    pub playlists: Option<Vec<model::PlaylistRow>>,
    pub playlist_note: Option<String>,
    pub adding_playlist: bool,
    /// The page a phone fills the TV's form in on: its address, code and what was added (core's phone_form.rs).
    pub phone_form: Option<serde_json::Value>,
    /// The form and open-generation `phone_form` belongs to, so a late reply can't replace another form's page.
    pub(crate) phone_form_tag: Option<(&'static str, u64)>,
    /// Bumped whenever the TV asks for another form or closes it.
    pub(crate) phone_form_gen: u64,
    /// The form last asked of core, to clear the old page's code as soon as the form changes.
    pub(crate) phone_form_asked: Option<&'static str>,
    pub phone_form_at: f64,
    pub playlists_at: f64,
    /// Whether core is asked about a playlist now, and the one it took last.
    pub playlist_busy: bool,
    pub playlist_added: Option<String>,
    /// Adding a source, by its step (ui/setup.rs).
    pub(crate) setup: Option<ui::setup::Step>,
    /// What there is to watch without any source (core's free.rs).
    pub free: Option<model::Free>,
    /// What is on its channels now, and when to ask again.
    pub free_now: model::FreeNow,
    pub free_now_due: f64,
    /// Add-playlist form: 0 Xtream, 1 M3U, 2 Stalker.
    pub pl_kind: u8,
    pub pl_name: TextEdit,
    pub pl_url: TextEdit,
    pub pl_user: TextEdit,
    pub pl_pass: TextEdit,
    pub pl_mac: TextEdit,
    pub tmdb_key_edit: TextEdit,
    pub pair_code_edit: TextEdit,
    /// Approving another device's sign-in code from this (signed-in) phone: the entered code and,
    /// once checked, (code, device name, fingerprint) awaiting confirmation.
    pub approve_code_edit: TextEdit,
    /// Watch together's own fields: a room's code, and a message to it.
    pub room_code_edit: TextEdit,
    pub room_chat_edit: TextEdit,
    pub approve_pending: Option<(String, String, String)>,
    /// The last sign-in code that was scanned, and the key its QR code has.
    approve_scanned: Option<(String, String)>,
    /// When a title was opened whose page isn't here yet (wall clock, ms), for the log's "title page".
    title_pressed: Option<i64>,
    /// When a title or person page that couldn't be loaded is asked for again (on `clock`).
    pub(crate) page_retry: Option<f64>,
    /// A join invitation this signed-in device is showing (code, QR module rows, poll deadline).
    pub join_showing: Option<(String, Vec<String>, f64)>,
    join_poll_at: f64,
    /// A camera QR scan is in flight (Android): which flow its result routes to (true = pair to a server by code).
    pub scanning_qr: bool,
    pub qr_for_server: bool,
    qr_started_at: f64,
    qr_last_frame: f64,
    /// When camera permission was first seen granted / last open_camera attempt, for bounded retries.
    qr_camera_since: f64,
    qr_camera_try: f64,
    pub qr_preview: Option<rune::image::Pixels>,
    qr_preview_ver: u64,
    /// "••••1234" of the TMDB key core holds, when one is set.
    pub tmdb_hint: Option<String>,
    pub omdb_key_edit: TextEdit,
    /// "••••1234" of the OMDB key core holds, when one is set.
    pub omdb_hint: Option<String>,
    /// Last /health reply from the connected core (embedded or hand-entered server), for the Server page.
    pub server_health: Option<serde_json::Value>,
    /// LAN servers this device's core found announcing themselves (name, http base), for pairing without typing an address.
    pub discovered: Vec<(String, String)>,
    pub server_addr_edit: TextEdit,
    pub server_secret_edit: TextEdit,
    pub addons: Option<model::Addons>,
    /// Add-on rows, debrid keys and imports, by `ext.rs`.
    pub(crate) ext: ext::Ext,
    pub addon_edit: TextEdit,
    pub addon_note: Option<String>,
    pub addon_busy: bool,
    /// Media servers connected to this account (/api/media-servers), the kind whose form is open, and its pending Quick Connect.
    pub servers: Option<serde_json::Value>,
    pub(crate) server_kind: model::ServerKind,
    pub server_address: TextEdit,
    pub server_user: TextEdit,
    pub server_password: TextEdit,
    pub server_token: TextEdit,
    pub(crate) server_pending: Option<(model::ServerKind, serde_json::Value)>,
    pub server_found: Vec<serde_json::Value>,
    pub server_note: Option<String>,
    pub server_busy: bool,
    server_check_at: f64,
    /// Trakt and Simkl for this profile (/api/integrations), and the device sign-in waiting for approval.
    pub integrations: Option<serde_json::Value>,
    pub integration_pending: Option<serde_json::Value>,
    pub integration_note: Option<String>,
    pub integration_busy: bool,
    integration_poll_at: f64,
    /// Bumped when the profile changes, so a reply for the old one is dropped.
    integration_gen: u64,
    /// MDBList's key hint, chosen lists and Home shelves (/api/mdblist).
    pub mdblist: Option<serde_json::Value>,
    pub mdblist_key_edit: TextEdit,
    pub mdblist_hint: Option<String>,
    pub mdblist_busy: bool,
    pub mdblist_note: Option<String>,
    pub account_note: Option<String>,
    /// The Settings page that's open: None is a phone's list, and the first page where the list is beside it.
    pub(crate) settings_page: Option<ui::settings::Page>,
    /// What the profile this device is on asked to be told of.
    pub(crate) asked: notices::Asked,
    /// What Windows tells them of, and has told them.
    #[cfg(any(windows, test))]
    pub(crate) telling: telling::Telling,
    /// Settings' Library page.
    pub(crate) manage: ui::manage::Manage,
    /// The form or question open on a Settings page, one at a time.
    pub(crate) settings_form: Option<&'static str>,
    /// The device or playlist whose removal is being asked about.
    pub(crate) settings_remove: Option<String>,
    /// A remote is in the list of pages, so moving along it turns them.
    pub(crate) settings_in_list: bool,
    /// `/account/devices`: the account's address and the devices signed in to it.
    pub(crate) account_devices: Option<serde_json::Value>,
    account_devices_asked: u64,
    /// The enrolled settings as core last held them (applied at load): a local change enrols only
    /// what differs from this, so untouched keys never overwrite a newer account value.
    pub enrolled_cache: Option<serde_json::Map<String, serde_json::Value>>,
    /// Enrolled keys changed locally since the last core reply. A late `/api/settings` answer
    /// must not overwrite them; cleared when core echoes the local value.
    enrolled_dirty: BTreeSet<String>,
    /// The profile's look of subtitles that is on its way to core.
    pub(crate) subtitle_style_sent: Option<subs::Style>,
    /// OpenSubtitles, as Settings has it.
    pub(crate) found_service: found_subs::Service,
    /// Latest `/api/settings` ask; replies from older asks are ignored.
    enrolled_request: u64,
    /// Separates account/server scopes and serializes writes within one scope.
    enrolled_scope: u64,
    enrolled_inflight: bool,
    /// Allow enrolling pre-existing non-default local values when core has no key for them.
    /// Cleared (fenced) on a server/account switch so old account prefs aren't pushed into a new one.
    enrolled_seed: bool,
    /// Settings file read/save error shown on the Settings page (never a secret).
    pub prefs_note: Option<String>,
    pub dest: Dest,
    pub query: TextEdit,
    pub searched: String,
    search_due: Option<f64>,
    /// How often these words were asked for again while the channels were being sorted.
    search_waits: u8,
    search_generation: u64,
    /// The whole answer for these words is in, not only its films and shows.
    search_whole: bool,
    search_weights: held::Weights,
    pub results: Option<Vec<Card>>,
    /// What else the search found, beside the films and shows in `results`.
    pub found: Found,
    /// Search result filters: scope 0 all / 1 your own files; type 0 all / 1 films / 2 shows / 3 channels / 4 games / 5 people.
    pub search_scope: u8,
    pub search_type: u8,
    pub homes: [Option<Home>; 2],
    pub library: Option<Library>,
    /// Core's saved copies (/api/downloads), for the Library page's downloads area and the sidebar/popover.
    pub downloads: Vec<DownloadItem>,
    /// Precomputed badge lookups over `downloads` + `library.watchlist` (see
    /// `build_title_lookups`): rebuilt wherever either list is replaced, so a card build
    /// is a hash lookup instead of a scan of every download/watchlist entry per card.
    title_lookups: TitleLookups,
    /// Cached filtered/sorted listings (see `ListingCache`): `Rc` payloads keyed by
    /// `listing_rev` + source identity + filter/sort params, so a view rebuild reuses the
    /// last Library/Search/collection listing instead of refiltering, resorting and
    /// deep-cloning thousands of cards. Interior mutability because `view` takes `&State`
    /// (the same pattern as `Images`).
    listing_cache: RefCell<ListingCache>,
    /// Bumped wherever a listing source (`library` incl. its watchlist, `server_owned`,
    /// `homes`, `results`, `watching`) is replaced; part of every listing cache key.
    listing_rev: u64,
    /// Free bytes on the server's download volume (/api/downloads), when core reported it.
    pub downloads_free: f64,
    /// When /api/downloads was last asked for (on `clock`), to pace the poll's 1 s refresh while one runs.
    pub downloads_at: f64,
    /// Generation of the latest /api/downloads ask: a slower older answer landing later must not
    /// overwrite a newer list (every ask bumps it, whichever page asked).
    downloads_request: u64,
    /// The reusable downloads popover is open (from the sidebar indicator or mobile Downloads button).
    pub downloads_open: bool,
    /// What the other places have, and what is open in the panel (ui/downloads.rs).
    pub(crate) dl: ui::downloads::Panel,
    /// Recording's lists, logins and open warning (recordings.rs).
    pub(crate) rec: crate::recordings::Recordings,
    /// Aggregate download speed (MB/s), one sample per /api/downloads refresh, for the sidebar's bars.
    pub download_hist: Vec<f32>,
    /// Focused leaf key captured by `open_card`, restored by `back` when the title stack pops.
    pub focus_back: Option<String>,
    server_owned: Option<Vec<Card>>,
    owned_request: u64,
    pub watching: Vec<Watching>,
    pub personal_collection: Option<PersonalCollection>,
    pub personal_kind: u8,
    pub personal_sort: u8,
    pub personal_scroll: f32,
    pub watchlist_pending: bool,
    resume_on_start: Option<(Playing, bool)>,
    library_request: u64,
    /// Per-Home (/api/home/<kind>) request generation, bumped by every `load_home(i)` ask:
    /// a slower older answer (e.g. one started before core's catalogue was ready and
    /// answering from its cached view) landing after a newer one must not overwrite the
    /// newer Home or its `stale_homes` flag — payload equality is not freshness (§9.2).
    home_requests: [u64; 2],
    /// Latest outstanding ask per Home (`HomeAsk`: request generation, account/server epoch,
    /// and logical-clock lease expiry). Used only to suppress overlapping poll retries until
    /// completion or lease expiry; explicit refreshes supersede it.
    home_in_flight: [Option<HomeAsk>; 2],
    /// Account/server scope generation for Home asks: bumped wherever the account
    /// identity changes (sign-out, server switch via `reload_all`, a known-to-known
    /// account change in `check_account`), so a Home answer fetched under the old
    /// scope is dropped instead of landing on the new scope's state. First discovery
    /// (None -> known) is not a change and does not bump, mirroring `cached_preload_gen`.
    account_epoch: u64,
    /// Generation of the latest `check_account` (/health) ask: bumped on every call, so an
    /// older answer landing after a newer one, or after `sign_out` / `reload_all` re-asked,
    /// is dropped before it can restore an old account status or bump the epoch again.
    account_request: u64,
    /// Startup showed the previous session's saved home/library; refresh once core's catalogue is ready.
    stale_homes: [bool; 2],
    stale_library: bool,
    /// Generation guard for the async startup cached-view preload: bumped on route and
    /// account changes, so a late disk result can never overwrite live or another route's
    /// state (applies also require the slot to still be empty).
    cached_preload_gen: u64,
    pub watchlist_note: Option<String>,
    pub watching_note: Option<String>,
    pub imdb_scores: HashMap<String, Option<String>>,
    /// What AniList adds to a title's page, once asked; None while it hasn't answered.
    pub(crate) anime_pages: HashMap<(bool, i64), Option<ui::anime::Anime>>,
    /// By (show, TMDB id); none: it has no score. One that isn't here hasn't been answered yet.
    pub card_imdb_scores: HashMap<(bool, i64), Option<String>>,
    card_scores_asked: HashSet<(bool, i64)>,
    /// AniList's score of each anime card, of 100. None: it has none, so the card has TMDB's and IMDb's as any other.
    pub anime_scores: HashMap<(bool, i64), Option<i64>>,
    /// Anime cards in sight whose score isn't asked for yet, and whether core is being asked about others: one question at a
    /// time, with everything that came into sight meanwhile in the next.
    anime_wanted: Vec<(bool, i64)>,
    anime_scores_asked: HashSet<(bool, i64)>,
    anime_asking: bool,
    pub card_artwork: HashMap<(bool, i64), Option<CardArtwork>>,
    pub removing_watching: bool,
    pub server: ServerState,
    server_due: f64,
    server_request: u64,
    /// How this PC stands (core's `glance`), as tray.rs or poll heard it, and its panel.
    pub pc: Option<serde_json::Value>,
    pc_at: f64,
    /// Another device took the stream this one played.
    pub taken: Option<in_use::Taken>,
    /// The screen has been asked to stay on.
    awake: bool,
    /// The account's menu is open, on a computer.
    pub account_open: bool,
    /// Who watches here, the first one first. Empty until core has said.
    pub profiles: Vec<model::Profile>,
    /// The profile being made or changed in the account menu.
    pub profile_edit: Option<ProfileEdit>,
    pub matching: Option<model::MatchingSummary>,
    pub open: Vec<Open>,
    hover: Option<(f64, std::rc::Rc<Card>)>,
    /// What the shortcuts keep between two presses.
    pub(crate) keys: ui::shortcuts::Keys,
    // A missing page here means the request is in flight. Positions expire with the entry.
    titles: std::collections::VecDeque<(f64, Open)>,
    /// The banner's title on Movies, on Shows and among the free titles ([`FREE_HERO`]).
    pub hero: [usize; 3],
    pub hero_at: f64,
    pub hero_visible: [bool; 3],
    /// The carousel under the pointer, whose arrows show.
    pub hover_row: Option<String>,
    /// Files the server has probed (by media key), for the Sources panel; None while asked.
    pub probes: HashMap<String, Option<model::Probe>>,
    /// The open Sources dialog's list (by the path it came from), and when it was last asked for.
    pub sources: Option<(String, model::Sources)>,
    pub sources_at: f64,
    /// Generation + path of the Sources request currently wanted: bumped whenever the popover
    /// is retargeted or closed, so a late answer for a previous title/episode is dropped.
    sources_gen: u64,
    sources_target: Option<String>,
    /// The path and next retry time of a Sources ask made on a stall, to know what line to home is carrying.
    slow_sources_asked: Option<(String, f64)>,
    /// The show-level Sources overview (/api/show-sources/<tmdb>) for the open title: its list
    /// (None while asked), whether it is showing, the season chosen in it, and when it was asked.
    pub show_sources: Option<model::ShowSources>,
    pub show_sources_open: bool,
    pub show_sources_season: i64,
    show_sources_at: f64,
    /// Same guard as `sources_gen` for the overview's ask (bumped on retarget/close/navigation).
    show_sources_gen: u64,
    show_sources_target: Option<String>,
    /// The per-season picker inside the show overview (/api/show-season-sources/<tmdb>/<season>):
    /// its list (None while asked), whether it is showing, the selected show-copy source id, the
    /// episodes selected for batch download, whether exact sizes are being fetched, and the note.
    pub show_season_sources: Option<model::ShowSeasonSources>,
    pub show_season_download_open: bool,
    pub show_season_source: Option<String>,
    pub show_season_episodes: Vec<i64>,
    pub show_season_sizes_loading: bool,
    pub show_season_note: Option<ui::downloads::Note>,
    /// What the last one-tap episode download ("quick download") said, for a moment.
    pub show_quick_note: Option<ui::downloads::Note>,
    /// Guards for the season ask and the sizes ask (bumped on retarget/close/navigation; every
    /// season-related ask bumps both, so any superseded answer is dropped).
    show_season_gen: u64,
    show_season_target: Option<String>,
    show_season_sizes_gen: u64,
    show_season_sizes_target: Option<String>,
    /// Same guard for the player's Episodes popover (bumped on retarget/close/new play).
    episodes_gen: u64,
    /// Which sources the dialog shows: 0 all, 1 your server, 2 playlists, 3 torrents.
    pub source_filter: u8,
    /// The source whose full file details are open in the Sources sheet, if any.
    pub source_expanded: Option<String>,
    /// The version whose copies are all listed in the Sources sheet (`ui::version_of`).
    pub source_copies: Option<String>,
    /// What the last Download asked for, for a moment.
    pub source_note: Option<String>,
    /// The player's Sources popover is open (same list/fetch as the title page's sheet).
    pub player_sources: bool,
    /// The player's episode selector is open, with the show's title page once loaded.
    pub player_episodes: bool,
    pub player_title: Option<model::TitlePage>,
    /// The season submenu chosen in the player's episode popover (defaults to the playing season).
    pub player_episode_season: Option<i64>,
    /// A busy-exhausted play asked core for its sources to auto-fallback to another copy.
    pub fallback_pending: bool,
    /// The media key that fallback fetch is for; cleared with it on success, failure or staleness.
    fallback_for: Option<String>,
    pub play: Option<Play>,
    /// The Multiview session while several streams play alongside one another. None is the ordinary single player.
    #[cfg(engine)]
    pub multiview: Option<multiview::Multiview>,
    /// The chooser is open over the player or the page it was opened from. J9 draws it while true.
    #[cfg(engine)]
    #[allow(dead_code)]
    pub(crate) mv_chooser: bool,
    /// Core's last capacity answer for the chooser (cached accounts, no provider ask).
    #[cfg(engine)]
    #[allow(dead_code)]
    pub(crate) mv_capacity: Option<multiview::Capacity>,
    /// Another device holds the stream a pane asked for, for the existing in-use card.
    #[cfg(engine)]
    #[allow(dead_code)]
    pub(crate) mv_holder: Option<in_use::Holder>,
    /// The refused pane's key, item and stop state, so the card's action stops that stream and adds that pane.
    #[cfg(engine)]
    mv_holder_key: Option<String>,
    #[cfg(engine)]
    mv_holder_item: Option<Playing>,
    #[cfg(engine)]
    mv_holder_stopping: bool,
    /// A key whose other device was just stopped, opened next without asking again.
    #[cfg(engine)]
    mv_take: Option<String>,
    /// A live preview taken off its card when the chooser opened, for the matching pane or to drop.
    #[cfg(engine)]
    mv_preview: Option<(String, Box<dyn backend::Backend>)>,
    /// Per-pane retry and position bookkeeping, keyed by pane id.
    #[cfg(engine)]
    mv_book: HashMap<String, PaneBook>,
    /// Lane and shared backend per pane id (the chosen pane is also what `play` drives).
    #[cfg(engine)]
    mv_lanes: HashMap<String, Lane>,
    /// Panes asked for in the latest claim whose answer has not arrived yet.
    #[cfg(engine)]
    mv_pending: Vec<multiview::Proposed>,
    /// Next pane number for this session.
    #[cfg(engine)]
    mv_seq: u32,
    /// This device's pane cap for the session (2 on a phone, 4 otherwise); 0 before the first session.
    #[cfg(engine)]
    mv_max: usize,
    /// The user's volume last given to the session, so a volume change sends one update.
    #[cfg(engine)]
    mv_volume: f32,
    /// The pane id `play` is currently bound to.
    #[cfg(engine)]
    mv_bound: Option<String>,
    /// The engine lane `play`'s current backend was opened on (0 for the ordinary single player).
    #[cfg(engine)]
    mv_play_lane: u8,
    pub images: Images,
    pub clock: f64,
    /// When the player volume was last written to prefs (on `clock`), to coalesce drag saves.
    volume_saved_at: f64,
    pub waker: Option<Waker>,
    pub fullscreen: bool,
    /// The player is the small one in a corner of the screen (small.rs).
    pub small: bool,
    /// Full screen came with the film, and goes with it.
    film_full: bool,
    /// Whether a film was on when that was last looked at.
    film_on: bool,
    pub mac_buttons: MacButtons,
    pub updates: updates::Updates,
    /// Whether a Mac's window was in full screen when that was last looked at.
    #[cfg(target_os = "macos")]
    window_full: bool,
    /// The sleep timer: when (on `clock`) playback pauses, and how many minutes it was set for.
    pub sleep: Option<(f64, u32)>,
    /// Library filters: 0 all, 1 films, 2 shows; a genre; 0 recently added, 1 A–Z, 2 newest, 3 top rated (the same
    /// genre and sort serve the homes' "On your server" grids).
    pub lib_type: u8,
    /// Sort and genre per (destination, scope) slot: movies scopes 0-2, shows 3-5, library 6.
    /// Each scope keeps its own (proposal Phase 1: independent browse state per scope).
    pub sorts: [u8; 7],
    /// Selected genres per slot (multi-select; empty is all genres).
    pub genres: [Vec<String>; 7],
    /// Include anime per slot (default true) and show NSFW per slot (default false: hidden).
    pub anime: [bool; 7],
    pub nsfw: [bool; 7],
    /// The Library leaves out what was seen to the end.
    pub unwatched: bool,
    /// Core is being told that something was watched.
    pub marking: bool,
    /// Saved page scroll per filter slot, plus a separate Home slot at 7. Restored when returning.
    pub page_scroll: [f32; 8],
    prev_open_len: usize,
    /// Movies and Shows catalogue scope: 0 all (the home landing), 1 your server.
    /// (The old Playlists scope — the provider's entire catalogue in one grid — was removed as useless.)
    pub scope: [u8; 2],
    /// The open dropdown ("sort", "genre", "playlist").
    pub menu: Option<&'static str>,
    /// The ambient background: the art it's tinted from, the waves' clock and their four inks.
    pub art: Option<String>,
    pub accents: HashMap<String, [f32; 3]>,
    /// TV focus memory: the card last focused in each row (by row key), the last row that held a
    /// focused card, and the rotating-carousel active index per carousel key.
    pub row_focus: HashMap<String, String>,
    pub row_left: Option<String>,
    pub last_card_row: Option<String>,
    /// One-shot keyed bypass of `tv_follow`'s row-memory redirect: set for an explicit focus
    /// restoration to this exact target key. Keyed so a hero/non-row origin (which has no lined
    /// `tv_follow` gain) never leaves a sticky skip for the next shelf landing; consumed by the
    /// first card/hero gain regardless of whether it matches.
    pub skip_row_memory_once: Option<String>,
    /// The page's rows and their stops for the TV D-pad (see `nav_grid`), listed by each build.
    pub nav_rows: RefCell<Vec<nav_grid::Row>>,
    /// A grid step still waiting for its stop to mount.
    nav_pending: Option<nav_grid::Pending>,
    /// The column the D-pad is in, among rows that share columns (`nav_grid::Row::at`).
    pub nav_x: Option<f32>,
    pub carousel_active: HashMap<String, usize>,
    /// Card focus growth: the keyboard-focused card key and the pointer-hovered card key. A
    /// focused/hovered card reserves extra slot padding so neighbours move aside and the scaled
    /// card can never be clipped by its shelf or grid.
    pub card_grow_focus: Option<String>,
    /// 1 while a TV page's hero art itself has focus: its wash (`ui::hero`).
    pub hero_lit: rune::Live<f32>,
    pub card_grow_hover: Option<String>,
    /// The PIN pad, while it's open.
    pub(crate) pin_entry: Option<ui::PinEntry>,
    /// Who is signing in to this account elsewhere, waiting for someone here to pick the number they see.
    pub(crate) asks: Vec<Ask>,
    /// What came of the last one, until it's read.
    pub(crate) ask_note: Option<String>,
    /// The parental controls were unlocked with the PIN this session.
    pub parental_ok: bool,
    /// Last focused key seen by poll (for D-pad focus ticks) and when an arrow key was pressed.
    pub last_focus_key: Option<String>,
    pub tv_dpad_at: Option<f64>,
    /// TV top-bar opacity: 1.0 at the top of the page and while search/a menu is engaged
    /// or focus is in the bar, dimming to 0.55 once scrolled (see `sync_tv_bar_opacity`).
    /// `ui/tv.rs` binds it to the whole bar row via `live_opacity`; there is no backing
    /// shade/strip element behind the bar on TV any more.
    pub tv_bar_opacity: rune::Live<f32>,
    /// Header-row opacity Live: stays 1.0 on phone and TV (phone/touch headers
    /// never dim, so they are never opacity-isolated). TV drives `tv_bar_opacity`. On desktop
    /// search and the circle beside it bind this and dim to 0.55 once scrolled.
    pub desktop_header_opacity: rune::Live<f32>,
    /// Desktop browse header title/back block opacity: 1.0 at the top and 0.0 by ~96pt of
    /// scroll (see `desktop_header_title_opacity_target`). Search and the right-side
    /// circle bind `desktop_header_opacity` instead, so they stay visible. Desktop
    /// only; TV and phone/touch keep it at 1.0.
    pub desktop_header_title_opacity: rune::Live<f32>,
    /// Live TV's tabs in the desktop header: as dim as search beside them, and how far they are into the title's place.
    pub live_tabs_opacity: rune::Live<f32>,
    /// The glass behind them, there once the page is under them.
    pub live_tabs_glass: rune::Live<f32>,
    pub live_tabs_offset: rune::Live<[f32; 2]>,
    /// Latest page scroll offset (pt) reported by `set_tv_scroll`; drives the TV bar dim
    /// and desktop title fade (phone/touch headers never dim).
    pub page_scroll_y: f32,
    /// Non-TV search field focus flag; counts as engaged for the TV bar dim
    /// (`sync_header_opacity`). Phone/touch headers never dim.
    pub search_focus: bool,
    /// The on-screen keyboard is open on TV; `tv_field_key` says which field it edits
    /// ("search" or a Settings/sign-in field key).
    pub tv_keys: bool,
    pub tv_field_key: &'static str,
    pub tv_keyboard_shift: bool,
    /// The TV keyboard is showing its inline/system text field for hardware or OS IME entry.
    pub tv_keyboard_system: bool,
    /// Context attached to the focused card/episode (not the open menu).
    pub tv_focus_ctx: Option<TvFocusContext>,
    /// The open long-press/Menu context menu, if any.
    pub tv_context: Option<TvContext>,
    /// Focus key to restore when the context menu closes without navigating (set by
    /// `dismiss_tv_context` / staying actions in `activate_tv_context`, consumed by poll).
    pub tv_context_restore: Option<String>,
    /// A new `play` asked poll to land focus on the player's pause button (poll owns the Tx).
    pub play_focus_pending: bool,
    /// TV OK hold tracking: (clock at key-down, focused key). `tv_long_fired` means the hold
    /// reached the context threshold and the release must not press the primary action.
    tv_ok_down: Option<(f64, String)>,
    tv_long_fired: bool,
    /// Hold-to-open progress ring anchor: the held control's key while a keyboard OK hold or a
    /// pointer hold is pending its ~550 ms context long-press; None when no hold is pending,
    /// after it fired, or once focus has moved off the held control. Only appear/disappear (and
    /// anchor change) rebuild the view; the numeric progress rides `tv_hold_progress` live.
    pub tv_hold_ring: Option<String>,
    /// Hold ring head rotation in radians (progress 0..1 × TAU), published by poll each tick
    /// and bound via `live_rotation` in `ui/tv.rs`, so advancing the ring repaints without a
    /// full Discovery/page rebuild at ~60 Hz during a hold.
    pub tv_hold_progress: rune::Live<f32>,
    /// Pointer (mouse/touch) hold in flight: (control key, poll-clock start), armed by
    /// `pointer_hold_start` on press-down and cleared by `pointer_hold_end` on release.
    pub tv_pointer_hold: Option<(String, f64)>,
    /// Hold-Up-to-nav state machine (see `TvUpHold`): armed by a fresh Up keydown while
    /// TV browsing (Settings included), jumped once by poll at `TV_UP_HOLD`, and cleared
    /// on release, other keys, pointer presses, and route/modal changes.
    tv_up_hold: TvUpHold,
    /// An accepted Up move is in flight that may land on a top stop (nav bar, or a
    /// title page's Back button): the next observed crossing scrolls the page fully
    /// to the top where the ui.rs focus-exit hook does not already do it — Live
    /// (hook-skipped) and title-back landings (not nav stops for the hook). Consumed
    /// by the first focus change observed after it is set, and expires
    /// `UP_FLAG_GRACE_SECS` after that (an edge no-op Up leaves no focus change
    /// to consume it — without expiry it would fire on a much later landing).
    up_to_nav_pending: Option<f64>,
    /// When `back()` last queued origin-card reveals, so poll's saved-scroll
    /// restore (which would otherwise win over the reveal) stands down once.
    /// Freshness-bounded like `up_to_nav_pending`; consumed by the restore site.
    back_reveal_at: Option<f64>,
    /// TV title/person route entry instant (logical clock) for the immediate-focus
    /// upgrade: entry focuses the always-mounted Back stop at once (the Play stop
    /// only mounts once page data lands — in the stage-C fixture, never), and poll
    /// upgrades to the route's sensible default once data lands if untouched.
    title_entry_at: Option<f64>,
    /// Any key/pointer interaction since title entry (upgrades must not steal focus
    /// from a user who already navigated).
    title_entry_touched: bool,
    /// TV arrow hold-repeat throttle: event-arrival instant of the last accepted repeat and
    /// how many repeats this hold has accepted (the accepted interval ramps 0.16 s down to
    /// 0.06 s). Event instants (`Tx::input_time`), not poll `clock`: several keys delivered in
    /// one delayed frame share one poll clock, which dropped later taps. Reset on arrow
    /// key-down and key-up; browsing only (the player owns its own repeats).
    pub tv_repeat_at: Option<rune::time::Instant>,
    pub tv_repeat_steps: u32,
    /// Event-arrival instant of the last accepted browsing arrow move, for the
    /// `MIN_TV_ARROW_STEP` floor between fresh taps (held repeats use the ramp above
    /// instead). Arrow key-up does not clear it (rapid keydown/keyup taps must not bypass
    /// the floor); route changes do.
    pub tv_last_move: Option<rune::time::Instant>,
    /// One synthetic Return follows a short OK release, so the key-up path can run the normal
    /// primary press after the hold was observed.
    tv_synthetic_enter: bool,
    /// Held Left/Right seek repeats in the TV player, for acceleration.
    tv_seek_repeat: u32,
    /// Phone search mode (compact bars): the bottom pill swaps to a search field + close circle.
    /// The search page is up, with or without anything typed. A TV's is while its keys are (`ui::tv_finding`).
    pub search_open: bool,
    /// What it was opened over: the title that was open, and how far down its page was.
    search_over: (Vec<Open>, f32),
    pub waves_time: rune::Live<f32>,
    /// Whether the Discovery waves backdrop is currently on screen (set by its on_visible).
    /// Waves animate and re-tint only while this is true and a Discovery page is showing.
    pub waves_visible: bool,
    /// The waves behind the page (not a TV's): 1 while `waves_visible`, else 0.
    pub waves_opacity: rune::Live<f32>,
    /// The waves move until this time (seconds on `clock`), then rest an idle window.
    /// Armed by `stir` and on becoming visible (see poll); 0 = not yet armed.
    pub waves_until: f64,
    /// Last poll's `waves_on_screen`, so becoming visible can arm a fresh 8 s window.
    pub waves_was_on_screen: bool,
    /// Last time becoming visible itself armed the window (TV flap guard, see poll).
    pub waves_visible_armed_at: f64,
    waves_last: f64,
    /// TV/arm32 waves tile (480x270), regenerated by poll at a capped cadence and shown
    /// mirror-wrapped by `ui::waves`; empty (transparent over the canvas) until first
    /// generated, and never touched while the background is off.
    pub waves_pixels: rune::Pixels,
    /// Poll-clock time of the last tile generation (the cadence cap compares against it).
    waves_pixels_at: f64,
    /// Ink snapshot the current tile was generated from, so a tint change regenerates the
    /// still tile (and a live tile) exactly when the colours actually changed.
    waves_pixels_ink: [[f32; 4]; 4],
    /// Whether `waves_pixels` holds a generated tile yet.
    waves_pixels_ready: bool,
    pub inks: [rune::Live<[f32; 4]>; 4],
    ink_target: [[f32; 4]; 4],
    /// The UI's size: the explicit Interface size, else `fit_zoom` (desktop), else 1.0 on
    /// Android and in the phone/TV layout previews (see `apply_size`). TV renders at this
    /// native 1.0 by default (the smaller TV UI is the explicit `ui::tv_metrics` tokens);
    /// only the debug-only `JASKTV_TV_ZOOM` scales it further, in `ui::view`.
    pub zoom: f32,
    /// The desktop fit-to-width size (screen width / 1500, 1 to 1.4); 1.0 on Android and in
    /// the previews, so Automatic reads — and applies — 100% there.
    pub fit_zoom: f32,
    pub prefs: prefs::Prefs,
    /// Which of the website's scenes this is (demo.rs).
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    pub scene: Option<usize>,
}

/// A picture on its way to cards that already show its handle, empty: it fills in place and fades in, with no rebuild.
#[derive(Clone)]
pub(crate) struct Filling {
    pub(crate) pixels: rune::Pixels,
    /// 0 until the picture arrives.
    pub(crate) shown: rune::Live<f32>,
}

/// Posters and backdrops by URL. The view keeps its own image clones; this cache retains
/// recently used handles so browsing back need not fetch the image again.
pub struct Images {
    cache: Option<ImageCache>,
    slots: RefCell<HashMap<String, ImageSlot>>,
    access: Cell<u64>,
    last_prune: Cell<f64>,
    /// When the page should next be rebuilt for arrivals it has not shown yet (see `redraw_soon`).
    redraw_at: Cell<Option<f64>>,
    /// Handles cards show for pictures still on their way, by URL (see `Filling`).
    filling: RefCell<HashMap<String, Filling>>,
    /// URLs something built without a picture and without a `Filling`: their arrival needs a rebuild.
    built_blank: RefCell<HashSet<String>>,
    /// Whether the arrivals just applied need one (`net::batcher_loop`).
    pub(crate) arrivals_need_redraw: Cell<bool>,
    /// View generation, bumped once per `view()` build (see `begin_view`). Slots stamped
    /// with the current generation participated in the latest build; older generations
    /// are offscreen or unmounted and prune before current-build slots. This is build
    /// participation, NOT visibility: actual on-screen ownership lives in `visible`.
    generation: Cell<u64>,
    /// Bumped on every route change (`on_route_change`). Slots stamped with an older
    /// epoch belong to a page already left and prune first; visible owners from an
    /// older epoch are stale and released.
    route_epoch: Cell<u64>,
    /// Explicit visible ownership, by owner key (the artwork element's stable key plus
    /// the URL it shows, so one card showing several renditions registers each). Rune
    /// fires `on_visible` on visibility transitions only, and may not fire `false` when
    /// an element is virtually unmounted, so owners are also stamped with the view
    /// generation that last confirmed them (`note_present` at build, `set_visible` on
    /// transition) and stale owners are released by `release_stale_owners`.
    visible: RefCell<HashMap<String, VisibleOwner>>,
    /// URL -> total visible-owner count (derived from `visible`); a URL with a count
    /// here is on screen somewhere and its slot must never be pruned.
    visible_urls: RefCell<HashMap<String, u32>>,
    /// Set when a visible owner or a slot went away, so `reconcile_visible` only
    /// scans the visible set when it may have lost a slot, not on every poll.
    visible_dirty: Cell<bool>,
    /// Last-good decoded image per visible owner base (the owner key without its URL
    /// suffix, see `owner_base_of`), shown while that owner's current URL is still
    /// loading or failed to decode, so a URL change or replacement never flashes the
    /// placeholder over a previously valid image. Entries carry the route epoch they
    /// were stored under and are cleared on route change (`on_route_change`) and by
    /// the stale-owner sweep (`release_stale_owners`).
    fallback: RefCell<HashMap<String, FallbackImage>>,
    /// Watches for not-yet-decoded candidate images currently being displayed *over* a
    /// fallback/`prev` (see `slot_view`/`visible_image_fb`): the candidate handle is
    /// not mounted in the tree, so its decode-ready wake alone would repaint the old
    /// image and never re-read the slot. `take_decode_ready` (called from poll)
    /// reports each consumer's transition to decoded once, which marks the poll
    /// changed and rebuilds with the new image. Watches are scoped by consumer
    /// (owner base for fallback readers, `None` for plain slot peeks), URL, slot token
    /// and image id, so a stale token/request or one consumer re-reading its slot
    /// cannot consume another consumer's wake.
    pending_candidates: RefCell<HashMap<PendingWatchKey, PendingWatch>>,
    /// URL -> slot token for slots waiting on a decode-failure retry. Visible-budget
    /// admission refusal keeps that longer decode backoff instead of shrinking it to
    /// `queue_retry_delay`; binding the token makes a reissued/replaced slot miss.
    #[cfg(not(target_arch = "wasm32"))]
    decode_retry_slots: RefCell<HashMap<String, u64>>,
    /// Set when a slot may need poll's retry/decode sweep (an image arrived or was
    /// replaced, a retry was scheduled, or the route changed); cleared once a sweep
    /// leaves nothing pending, so settled slots are not scanned every poll.
    #[cfg(not(target_arch = "wasm32"))]
    retry_scan: Cell<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PendingWatchKey {
    owner: Option<String>,
    url: String,
    #[cfg(not(target_arch = "wasm32"))]
    token: u64,
    id: [u8; 32],
}

impl PendingWatchKey {
    fn token_matches(&self, token: u64) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        { self.token == token }
        #[cfg(target_arch = "wasm32")]
        { let _ = token; true }
    }
}

struct PendingWatch {
    /// True once poll has reported this candidate decoded. The watch stays until its
    /// consumer re-reads the slot (or its owner/token disappears), but later polls do
    /// not request another rebuild for an already-reported watch (e.g. a consumer
    /// whose builder Rune retained without running).
    reported: bool,
    /// Generation when this watch was armed (or last reset), so an owner watch armed
    /// before `set_visible` registers the owner gets the same one-generation grace as
    /// the owner itself instead of being swept on the next build.
    generation: u64,
    /// Wall-independent age bound for the 100 ms re-check timer: a decoder that
    /// stays pending without becoming ready or erroring must not spin poll forever.
    #[cfg(not(target_arch = "wasm32"))]
    armed_at: rune::time::Instant,
    #[cfg(target_arch = "wasm32")]
    checks: u32,
}

impl PendingWatch {
    fn new(generation: u64) -> Self {
        PendingWatch {
            reported: false,
            generation,
            #[cfg(not(target_arch = "wasm32"))]
            armed_at: rune::time::Instant::now(),
            #[cfg(target_arch = "wasm32")]
            checks: 0,
        }
    }

    fn rearm(&mut self, generation: u64) {
        self.generation = generation;
        #[cfg(not(target_arch = "wasm32"))]
        { self.armed_at = rune::time::Instant::now(); }
        #[cfg(target_arch = "wasm32")]
        { self.checks = 0; }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn expired(&self, now: rune::time::Instant) -> bool {
        now.saturating_duration_since(self.armed_at) >= PENDING_WATCH_MAX_AGE
    }

    #[cfg(target_arch = "wasm32")]
    fn expired(&self) -> bool {
        self.checks > PENDING_WATCH_MAX_CHECKS
    }
}

/// A visible owner's last healthy image, kept across URL changes within one route epoch.
struct FallbackImage {
    image: Image,
    epoch: u64,
    /// URL this fallback image was loaded for; used to refuse a late completion for
    /// an older URL overwriting the fallback of a newer URL on the same owner base.
    url: String,
    /// View generation when this fallback was stored, for the same ordering check.
    generation: u64,
}

struct VisibleOwner {
    url: String,
    count: u32,
    epoch: u64,
    generation: u64,
}

struct ImageSlot {
    image: Option<Image>,
    /// Last healthy image for this same URL before `image`, kept so a decode failure
    /// of the current bytes falls back to the previous valid image instead of a
    /// placeholder (see `slot_display`). Counts toward the prune weight.
    prev: Option<Image>,
    used: u64,
    /// `Images::generation` when this slot was last asked for (see `Images::generation`).
    generation: u64,
    /// `Images::route_epoch` when this slot was last asked for (see `Images::route_epoch`).
    epoch: u64,
    #[cfg(not(target_arch = "wasm32"))]
    retry_at: Option<rune::time::Instant>,
    /// Retry attempts so far; drives the capped backoff (see `queue_retry_delay`).
    #[cfg(not(target_arch = "wasm32"))]
    retries: u8,
    /// Scheduling class of the current attempt (see `net::ImagePriority`): retries
    /// preserve it, so an offscreen speculative failure does not come back as a
    /// foreground request. A stronger ask upgrades the slot (and promotes any
    /// queued/in-flight request for the URL); a weaker ask never downgrades it.
    #[cfg(not(target_arch = "wasm32"))]
    priority: net::ImagePriority,
    /// Identity of this slot instance, so a late callback from a dropped request can't touch a newer slot.
    #[cfg(not(target_arch = "wasm32"))]
    token: u64,
}

/// One pass over the slots: a slot whose Rune decode failed keeps a poisoned handle (it would
/// otherwise sit as a permanent placeholder, since the slot never looks empty again), so evict
/// that cache entry by handle id, drop the handle, and schedule the retry on this slot's
/// existing path with a capped backoff (`decode_retry_delay`); then collect due retries with
/// their stored priority and the earliest not-yet-due deadline. The retry counter advances when
/// the retry actually re-requests (`request_prio`), so the backoff grows per failure cycle and
/// stays bounded.
#[cfg(not(target_arch = "wasm32"))]
fn retry_sweep<'a>(
    slots: impl Iterator<Item = (&'a String, &'a mut ImageSlot)>,
    cache: Option<&ImageCache>,
    decode_retry_slots: &mut HashMap<String, u64>,
    now: rune::time::Instant,
) -> (Vec<(String, net::ImagePriority)>, Option<rune::time::Instant>, bool) {
    let mut due = Vec::new();
    let mut earliest: Option<rune::time::Instant> = None;
    let mut again = false;
    for (url, slot) in slots {
        #[cfg(test)]
        RETRY_SLOTS_VISITED.with(|c| c.set(c.get() + 1));
        if slot.image.as_ref().is_some_and(|image| image.error().is_some()) {
            if let (Some(image), Some(cache)) = (slot.image.take(), cache) { cache.evict(image.id()); }
            slot.retry_at = Some(now + decode_retry_delay(slot.retries));
            decode_retry_slots.insert(url.clone(), slot.token);
        }
        if slot.retry_at.is_some() || slot.image.as_ref().is_some_and(|image| !decoded_successfully(image)) {
            again = true;
        }
        let Some(at) = slot.retry_at.filter(|_| slot.image.is_none()) else { continue };
        if now >= at { due.push((url.clone(), slot.priority)); }
        else { earliest = Some(earliest.map_or(at, |e| e.min(at))); }
    }
    (due, earliest, again)
}

impl Images {
    fn blank() -> Self {
        Images {
            cache: None,
            slots: RefCell::new(HashMap::new()),
            access: Cell::new(0),
            last_prune: Cell::new(0.0),
            redraw_at: Cell::new(None),
            filling: RefCell::new(HashMap::new()),
            built_blank: RefCell::new(HashSet::new()),
            arrivals_need_redraw: Cell::new(false),
            generation: Cell::new(0),
            route_epoch: Cell::new(0),
            visible: RefCell::new(HashMap::new()),
            visible_urls: RefCell::new(HashMap::new()),
            visible_dirty: Cell::new(true),
            fallback: RefCell::new(HashMap::new()),
            pending_candidates: RefCell::new(HashMap::new()),
            #[cfg(not(target_arch = "wasm32"))]
            decode_retry_slots: RefCell::new(HashMap::new()),
            #[cfg(not(target_arch = "wasm32"))]
            retry_scan: Cell::new(true),
        }
    }

    fn touch(&self) -> u64 {
        let used = self.access.get().wrapping_add(1);
        self.access.set(used);
        used
    }

    /// Marks a new view build: slots asked for from here on carry this generation, so
    /// `prune` can tell artwork participating in the current build from earlier builds.
    /// Also releases visible owners not confirmed in the previous build (see
    /// `release_stale_owners`): an element virtually unmounted or swapped out by a route
    /// change may never receive `on_visible(false)`, and a leaked owner would pin its
    /// slot forever.
    pub(crate) fn begin_view(&self) {
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        self.redraw_at.set(None);
        self.release_stale_owners(generation);
    }

    /// Shows arrived artwork or ratings with one rebuild for everything that lands within `ART_REDRAW`,
    /// instead of one each: while scrolling into new rows they land on nearly every frame, and a rebuild
    /// takes longer than a frame. Any other rebuild in the meantime shows them too (`begin_view`).
    pub(crate) fn redraw_soon(&self, tx: &mut Tx) {
        tx.live_only();
        if self.redraw_at.get().is_none() {
            // Nothing moves yet while the app opens, so the first pictures needn't wait for company.
            let wait = if startup::opening(tx.clock()) { ART_REDRAW.min(0.03) } else { ART_REDRAW };
            self.redraw_at.set(Some(tx.clock() + wait));
            tx.wake_after(std::time::Duration::from_secs_f64(wait));
        }
    }

    /// Whether the rebuild `redraw_soon` asked for is due now. `moved`: how long ago the remote last moved. While the page
    /// is still gliding from that, it waits (a second at most), so what lands on the way shows with one rebuild at rest
    /// rather than several frames dropped from the glide.
    fn redraw_due(&self, now: f64, moved: Option<f64>, tx: &mut Tx) -> bool {
        let Some(at) = self.redraw_at.get() else { return false };
        if now < at {
            tx.wake_after(std::time::Duration::from_secs_f64(at - now));
            return false;
        }
        if let Some(moved) = moved.filter(|m| *m < GLIDE_REST && now - at < 1.0) {
            tx.wake_after(std::time::Duration::from_secs_f64(GLIDE_REST - moved));
            return false;
        }
        self.redraw_at.set(None);
        true
    }

    /// Registers (counted) that artwork element `owner` is showing `url` on screen, or
    /// releases that registration. The owner key is stable across rebuilds for one
    /// logical element and includes the URL, so a card with several renditions (poster,
    /// wide art, network logo, inset still) registers each under its own key.
    pub(crate) fn set_visible(&self, handle: &AppHandle<State>, owner: &str, url: &str, visible: bool) {
        if visible {
            self.register_visible(owner, url);
            // Focused: a visible card's art outranks other visible and speculative
            // work, and this also promotes a still-queued/running speculative
            // request for the same URL.
            self.request_prio(handle, url, net::ImagePriority::Focused);
        } else {
            self.unregister_visible(owner, url);
        }
    }

    fn register_visible(&self, owner: &str, url: &str) {
        let epoch = self.route_epoch.get();
        let generation = self.generation.get();
        let mut swap: Option<(String, u32)> = None;
        {
            let mut visible = self.visible.borrow_mut();
            let entry = visible.entry(owner.to_string()).or_insert(VisibleOwner { url: url.to_string(), count: 0, epoch, generation });
            if entry.url != url {
                // Owner keys include the URL by construction, so this is defensive: keep
                // the derived URL counts in step if a key is ever reused for another URL.
                swap = Some((std::mem::replace(&mut entry.url, url.to_string()), entry.count));
                entry.count = 1;
            } else {
                entry.count = entry.count.saturating_add(1);
            }
            entry.epoch = epoch;
            entry.generation = generation;
        }
        if let Some((old_url, old_count)) = swap {
            decrement_visible_url(&mut self.visible_urls.borrow_mut(), &old_url, old_count);
        }
        let mut urls = self.visible_urls.borrow_mut();
        let count = urls.entry(url.to_string()).or_insert(0);
        *count += 1;
        drop(urls);
        self.visible_dirty.set(true);
    }

    fn unregister_visible(&self, owner: &str, url: &str) {
        let mut did = false;
        {
            let mut visible = self.visible.borrow_mut();
            let mut remove = false;
            if let Some(entry) = visible.get_mut(owner) {
                if entry.url == url && entry.count > 0 {
                    entry.count -= 1;
                    did = true;
                    remove = entry.count == 0;
                }
            }
            if remove { visible.remove(owner); }
        }
        if did { decrement_visible_url(&mut self.visible_urls.borrow_mut(), url, 1); }
    }

    /// Build-time confirmation that the element behind `owner` was built again this
    /// generation (see `Images::visible`): refreshes its stamp without creating an
    /// owner for an element that was never visible, so eagerly built offscreen cards
    /// do not become owners merely by existing in the tree.
    pub(crate) fn note_present(&self, owner: &str, url: &str) {
        let generation = self.generation.get();
        if let Some(entry) = self.visible.borrow_mut().get_mut(owner) {
            if entry.url == url { entry.generation = generation; }
        }
    }

    /// Drops owners last confirmed before the previous generation (`generation - 1`), or from
    /// an older route epoch. One generation of grace: owners confirmed by the build that
    /// just finished are kept until the next build proves the element still exists.
    fn release_stale_owners(&self, generation: u64) {
        let cutoff = generation.saturating_sub(1);
        let epoch = self.route_epoch.get();
        let mut stale: Vec<(String, u32)> = Vec::new();
        {
            let mut visible = self.visible.borrow_mut();
            visible.retain(|_, owner| {
                if owner.generation < cutoff || owner.epoch < epoch {
                    stale.push((owner.url.clone(), owner.count));
                    false
                } else {
                    true
                }
            });
        }
        if !stale.is_empty() {
            let mut urls = self.visible_urls.borrow_mut();
            for (url, count) in stale { decrement_visible_url(&mut urls, &url, count); }
        }
        // Last-good fallbacks follow their owners: drop entries whose owner base no
        // longer has a live visible owner (released above or unregistered since).
        // Borrow the base strings straight from the visible owners instead of cloning
        // one String per owner on every build, and skip the set entirely when neither
        // follower map has entries.
        let visible_owners = self.visible.borrow();
        let fallback_empty = self.fallback.borrow().is_empty();
        let watches_empty = self.pending_candidates.borrow().is_empty();
        if !fallback_empty || !watches_empty {
            let bases: HashSet<&str> = visible_owners.iter()
                .map(|(owner, entry)| owner_base_of(owner, &entry.url))
                .collect();
            if !fallback_empty {
                self.fallback.borrow_mut().retain(|base, entry| {
                    entry.epoch == epoch && bases.contains(base.as_str())
                });
            }
            // Fallback-reader watches follow their owners too; plain slot watches
            // (`owner: None`) are pruned by poll when their slot/token changes. A watch
            // armed this generation for an owner whose on_visible registration has not
            // landed yet gets the same one-generation grace as the owner itself.
            if !watches_empty {
                self.pending_candidates.borrow_mut().retain(|key, watch| match key.owner.as_deref() {
                    Some(base) => bases.contains(base) || watch.generation >= cutoff,
                    None => true,
                });
            }
        }
    }

    fn is_visible_url(&self, url: &str) -> bool {
        self.visible_urls.borrow().get(url).is_some_and(|&count| count > 0)
    }

    /// The loaded image at `url` for a lazy (build-time) peek: like `loaded`, but a
    /// visible-owned URL whose slot is missing or still pending is re-requested in the
    /// foreground instead of staying a placeholder. This is the recovery path for a
    /// card that remains visible across rebuilds — `on_visible` fired once when it
    /// became visible and will not fire again just because its handle was lost.
    pub(crate) fn visible_image(&self, handle: &AppHandle<State>, url: &str) -> Option<Image> {
        let img = self.visible_image_for(handle, url, None);
        self.note_blank(url);
        img
    }

    /// What a kept card (`ui::remembered_card`) would show for `url` were it built now, and the bookkeeping building it
    /// does: its owner is still there and its slot still in use.
    pub(crate) fn card_picture_version(&self, owner: &str, url: &str) -> (Option<[u8; 32]>, Option<[u8; 32]>, Option<[u8; 32]>, bool) {
        self.note_present(&format!("{owner}|{url}"), url);
        let mut slots = self.slots.borrow_mut();
        let (image, prev) = slots.get_mut(url).map_or((None, None), |slot| {
            slot.used = self.touch();
            slot.generation = self.generation.get();
            slot.epoch = self.route_epoch.get();
            // Not decoded yet, it may lose to an older picture (`slot_display`) and win once it is.
            (slot.image.as_ref().map(|i| { let mut id = i.id(); id[0] ^= u8::from(decoded_successfully(i)); id }), slot.prev.as_ref().map(|i| i.id()))
        });
        let shown = image.is_some();
        (image, prev, if shown { None } else { self.fallback_for(owner).map(|i| i.id()) }, self.filling.borrow().get(url).is_some_and(|f| f.shown.get() > 0.0))
    }

    /// Notes that something is built for `url` that only a rebuild can give its picture, if it has none yet.
    fn note_blank(&self, url: &str) {
        if self.slots.borrow().get(url).is_none_or(|slot| slot.image.is_none()) && !self.built_blank.borrow().contains(url) {
            self.built_blank.borrow_mut().insert(url.to_string());
        }
    }

    /// `visible_image_fb` for a card that can show a picture filling in: with nothing to show yet, the handle it will
    /// arrive in. With a picture, its `Filling` if it came that way, so a rebuild during the fade doesn't cut it.
    pub(crate) fn card_picture(&self, handle: &AppHandle<State>, owner: &str, url: &str) -> (Option<Image>, Option<Filling>) {
        let img = self.visible_image_fallback(handle, owner, url);
        if cfg!(target_arch = "wasm32") { return (img, None); }
        let arrived = self.slots.borrow().get(url).is_some_and(|slot| slot.image.is_some());
        if img.is_some() && !arrived { self.note_blank(url); return (img, None); }
        if img.is_some() { return (img, self.filling.borrow().get(url).cloned()); }
        let filling = self.filling.borrow_mut().entry(url.to_string())
            .or_insert_with(|| Filling { pixels: rune::Pixels::new(), shown: rune::Live::new(0.0) }).clone();
        // One that was filled before (its picture has since been dropped) can't be again.
        if filling.shown.get() > 0.0 { self.note_blank(url); return (None, None); }
        (None, Some(filling))
    }

    fn visible_image_for(&self, handle: &AppHandle<State>, url: &str, owner: Option<&str>) -> Option<Image> {
        if self.is_visible_url(url) {
            self.request_prio_for(handle, url, net::ImagePriority::Focused, owner)
        } else {
            self.loaded_for(Some(handle), url, owner)
        }
    }

    /// Reconciles this consumer's decode watch for `url`: `Some(id)` watches pending
    /// candidate `id` hidden behind a fallback/`prev`; `None` removes this consumer's
    /// watch for that URL. Returns true when a fresh (unreported) watch was armed and
    /// poll should be woken to guarantee a bounded re-check even if the image's own
    /// decode-ready wake already landed before the watch existed.
    fn sync_watch(&self, owner: Option<&str>, url: &str, token: u64, candidate: Option<[u8; 32]>) -> bool {
        #[cfg(target_arch = "wasm32")]
        let _ = token;
        let mut pending = self.pending_candidates.borrow_mut();
        let same_consumer = |key: &PendingWatchKey| match owner {
            Some(base) => key.owner.as_deref() == Some(base),
            None => key.owner.is_none() && key.url == url,
        };
        match candidate {
            Some(id) => {
                let key = PendingWatchKey {
                    owner: owner.map(str::to_owned),
                    url: url.to_string(),
                    #[cfg(not(target_arch = "wasm32"))]
                    token,
                    id,
                };
                // Only one watch per consumer (an owner base shows one URL at a time);
                // replace stale URL/id/token entries for it.
                pending.retain(|k, _| !same_consumer(k) || *k == key);
                let generation = self.generation.get();
                match pending.get_mut(&key) {
                    Some(watch) => {
                        if watch.reported {
                            watch.reported = false;
                            watch.rearm(generation);
                            true
                        } else {
                            // Still confirmed by a building consumer: refresh its
                            // sweep stamp without re-arming a wake.
                            watch.generation = generation;
                            false
                        }
                    }
                    None => {
                        pending.insert(key, PendingWatch::new(generation));
                        true
                    }
                }
            }
            None => {
                pending.retain(|k, _| !same_consumer(k));
                false
            }
        }
    }

    fn slot_token_for_candidate(&self, url: &str, candidate: &Image) -> Option<u64> {
        let slots = self.slots.borrow();
        let slot = slots.get(url)?;
        slot.image.as_ref().is_some_and(|image| image.id() == candidate.id()).then(|| slot_token(slot))
    }

    /// Like `visible_image`, but keyed by the owner's stable base — the exact key
    /// `set_visible` registered with its `|{url}` suffix appended, so `owner_base_of`
    /// derives this same base in the stale-owner sweep and on completion (callers
    /// build it once, including the stable card identity and rendition tag, and
    /// use it for both): an image that decoded successfully refreshes the owner's
    /// last-good fallback, and while `url` is still loading/decoding (or its slot
    /// holds a decode error) the previous
    /// valid image is returned instead of a placeholder, so changing the URL a card
    /// shows never flashes. The fallback survives URL changes within a route epoch and
    /// is cleared on route change and by the stale-owner sweep.
    pub(crate) fn visible_image_fb(&self, handle: &AppHandle<State>, owner: &str, url: &str) -> Option<Image> {
        let img = self.visible_image_fallback(handle, owner, url);
        self.note_blank(url);
        img
    }

    fn visible_image_fallback(&self, handle: &AppHandle<State>, owner: &str, url: &str) -> Option<Image> {
        let img = self.visible_image_for(handle, url, Some(owner));
        if let Some(image) = &img {
            if decoded_successfully(image) {
                self.store_fallback(owner, url, image);
                return img;
            }
        }
        let fallback = self.fallback_for(owner);
        // The fallback is shown over a not-yet-decoded candidate that is not mounted
        // in the tree: watch it so poll re-reads this slot once it decodes
        // (`take_decode_ready`), instead of leaving the old image up indefinitely.
        // Same race discipline as `slot_view`: re-check the candidate now and publish
        // it immediately if its decode landed since `visible_image` read it; otherwise
        // insert the watch unconditionally (a second decoded check here would lose the
        // watch — and possibly the only wake — when the decode completes in between).
        if let (Some(candidate), Some(fb)) = (&img, &fallback) {
            if fb.id() != candidate.id() {
                if decoded_successfully(candidate) {
                    self.store_fallback(owner, url, candidate);
                    self.sync_watch(Some(owner), url, 0, None);
                    return img;
                }
                if let Some(token) = self.slot_token_for_candidate(url, candidate) {
                    let fresh = self.sync_watch(Some(owner), url, token, Some(candidate.id()));
                    wake_for_watch(Some(handle), fresh);
                }
            }
        }
        fallback.or(img)
    }

    /// Records `image` as the last-good fallback for owner base `owner` (only images
    /// that finished decoding successfully qualify — a still-decoding handle has no
    /// error yet but nothing to show, so storing it would overwrite the last-good
    /// image with an undecoded one; the route epoch is stamped so a later route
    /// change or stale sweep drops it even if the entry lingers).
    fn store_fallback(&self, owner: &str, url: &str, image: &Image) {
        if !decoded_successfully(image) { return; }
        let (epoch, generation) = (self.route_epoch.get(), self.generation.get());
        let mut fallback = self.fallback.borrow_mut();
        if let Some(entry) = fallback.get_mut(owner) {
            if entry.epoch == epoch && entry.url == url && entry.image.id() == image.id() {
                entry.generation = generation;
                return;
            }
        }
        #[cfg(test)]
        FALLBACK_WRITES.with(|c| c.set(c.get() + 1));
        fallback.insert(owner.to_string(), FallbackImage {
            image: image.clone(),
            epoch,
            url: url.to_string(),
            generation,
        });
    }

    /// The last-good fallback for owner base `owner` in the current route epoch.
    fn fallback_for(&self, owner: &str) -> Option<Image> {
        let epoch = self.route_epoch.get();
        let binding = self.fallback.borrow();
        let entry = binding.get(owner)?;
        (entry.epoch == epoch && decoded_successfully(&entry.image)).then(|| entry.image.clone())
    }

    /// Owner bases whose newest unambiguous visible URL is `url`, using the completion
    /// selection shared by `note_fallback_for_url` and `arm_completion_watches`. During
    /// the stale-owner grace window an old B|U1 entry can still be present after B switched
    /// to U2; only U2's base is eligible for a U2 completion, and an older stored fallback
    /// for another URL is not overwritten or re-armed by a stale completion. Ambiguous
    /// same-generation ties are skipped conservatively.
    fn completion_bases_for_url(&self, url: &str) -> Vec<String> {
        let epoch = self.route_epoch.get();
        let mut latest: HashMap<String, (String, u64, bool)> = HashMap::new();
        for (owner, entry) in self.visible.borrow().iter() {
            let base = owner_base_of(owner, &entry.url).to_string();
            match latest.entry(base) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert((entry.url.clone(), entry.generation, false));
                }
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    let (cur_url, cur_gen, ambiguous) = slot.get_mut();
                    if entry.generation > *cur_gen {
                        *cur_url = entry.url.clone();
                        *cur_gen = entry.generation;
                        *ambiguous = false;
                    } else if entry.generation == *cur_gen && entry.url != *cur_url {
                        *ambiguous = true;
                    }
                }
            }
        }
        let fallbacks = self.fallback.borrow();
        latest.into_iter().filter_map(|(base, (latest_url, latest_gen, ambiguous))| {
            if ambiguous || latest_url != url { return None; }
            if let Some(existing) = fallbacks.get(&base) {
                if existing.epoch == epoch && existing.url != url && existing.generation > latest_gen {
                    return None;
                }
            }
            Some(base)
        }).collect()
    }

    /// Stores a freshly loaded healthy `image` as the fallback of every visible owner
    /// currently showing `url` (the completion-side population of the fallback map;
    /// `visible_image_fb` also refreshes its own owner's entry on a healthy peek).
    fn note_fallback_for_url(&self, url: &str, image: &Image) {
        if !decoded_successfully(image) { return; }
        for base in self.completion_bases_for_url(url) {
            self.store_fallback(&base, url, image);
        }
    }

    /// Arms decode watches from the completion side for every eligible visible owner
    /// showing `url` that currently has a different healthy fallback (or `prev`) to
    /// display over the completed candidate. This covers consumers whose view builder
    /// Rune retained and therefore did not run to arm the watch itself. The eligibility
    /// set is the same as `note_fallback_for_url`'s, so a stale URL completion during
    /// the owner grace window neither arms an old-URL watch nor steals the newer URL's.
    fn arm_completion_watches(&self, handle: Option<&AppHandle<State>>, url: &str, token: u64, candidate_id: [u8; 32], prev_id: Option<[u8; 32]>) {
        let epoch = self.route_epoch.get();
        let bases = self.completion_bases_for_url(url);
        let mut fresh = false;
        for base in bases {
            let has_fallback = {
                let fallbacks = self.fallback.borrow();
                fallbacks.get(&base).is_some_and(|entry| {
                    entry.epoch == epoch && entry.image.id() != candidate_id && decoded_successfully(&entry.image)
                })
            } || prev_id.is_some_and(|id| id != candidate_id);
            if has_fallback {
                fresh |= self.sync_watch(Some(&base), url, token, Some(candidate_id));
            }
        }
        wake_for_watch(handle, fresh);
    }

    /// Re-requests, in the foreground, any visible-owned URL with no slot at all (its
    /// slot was dropped while owned, or never created). Slots that exist — loaded,
    /// in-flight or waiting to retry — are left to their existing paths (`loaded`,
    /// the completion callback, `retry_due`). Called from poll beside `prune`.
    fn reconcile_visible(&self, handle: &AppHandle<State>) {
        if !self.visible_dirty.replace(false) { return; }
        // Only clone URLs that actually lost their slot (normally none): once the
        // visible set has settled this is skipped entirely on later polls.
        let missing: Vec<String> = {
            let urls = self.visible_urls.borrow();
            let slots = self.slots.borrow();
            urls.keys().filter(|url| {
                #[cfg(test)]
                VISIBLE_LOOKUPS.with(|c| c.set(c.get() + 1));
                !slots.contains_key(url.as_str())
            }).cloned().collect()
        };
        for url in &missing {
            self.request_prio(handle, url, net::ImagePriority::Focused);
        }
        // Still absent (no cache yet, or art off): look again on the next poll.
        if !missing.is_empty() {
            let slots = self.slots.borrow();
            if missing.iter().any(|url| !slots.contains_key(url.as_str())) { self.visible_dirty.set(true); }
        }
    }

    /// Whether every picture on screen is in (and there are some): the launch's end (`startup`).
    fn all_shown(&self) -> bool {
        let (urls, slots) = (self.visible_urls.borrow(), self.slots.borrow());
        !urls.is_empty() && urls.keys().all(|url| slots.get(url).is_some_and(|slot| slot.image.as_ref().is_some_and(decoded_successfully)))
    }

    /// Estimated decoded bytes of currently visible-owned, loaded slots. When the
    /// visible set alone fills the prune budget, speculative admission stops (`request`)
    /// rather than evicting anything on screen.
    fn visible_bytes(&self) -> u64 {
        let urls = self.visible_urls.borrow();
        if urls.is_empty() { return 0; }
        let slots = self.slots.borrow();
        // Walk the visible URLs rather than every cached slot: speculative admission
        // checks this per lookahead/warm request, and cached slots grow far beyond the
        // on-screen set while scrolling Discovery. Use the same current+`prev` weight
        // as `prune`: a slot showing its last-good `prev` while the new image decodes
        // still occupies that memory on screen.
        urls.keys()
            .filter_map(|url| slots.get(url.as_str()))
            .map(|slot| slot_prune_weight(
                slot.image.as_ref(), slot.prev.as_ref(), image_decoded_weight,
                |a: &Image, b: &Image| a.id() == b.id(),
            ))
            .sum()
    }

    /// The image at `url` when it's loaded; asks for it the first time, as a
    /// foreground (`Visible`) request.
    pub fn get(&self, handle: &AppHandle<State>, url: &str) -> Option<Image> {
        let img = self.request_prio(handle, url, net::ImagePriority::Visible);
        self.note_blank(url);
        img
    }

    /// Like `get`, at the `Focused` class: the hero's art, which should beat every
    /// other foreground request (and promote a speculative/in-flight one).
    pub(crate) fn get_focused(&self, handle: &AppHandle<State>, url: &str) -> Option<Image> {
        let img = self.request_prio(handle, url, net::ImagePriority::Focused);
        self.note_blank(url);
        img
    }

    /// What a slot displays right now (`slot_display`), recording the slot's current
    /// image as a pending candidate when a fallback/`prev` is shown over it, so the
    /// poll-side `take_decode_ready` can re-read the slot once that candidate decodes.
    fn slot_view(&self, handle: Option<&AppHandle<State>>, url: &str, slot: &ImageSlot, owner: Option<&str>) -> Option<Image> {
        let shown = slot_display(&slot.image, &slot.prev);
        let token = slot_token(slot);
        let fresh = if let Some(candidate) = &slot.image {
            if shown.as_ref().is_some_and(|image| image.id() != candidate.id()) {
                // A fallback/`prev` was chosen over this candidate moments ago. If the
                // decode landed in between, publish the candidate now (and drop any
                // earlier watch) instead of relying on its wake still being unconsumed;
                // otherwise watch it unconditionally — gating the insert on a second
                // `decoded_successfully` check lost the watch when the decode completed
                // between the display choice and the check, leaving the fallback up
                // until some unrelated rebuild. The next poll's scan (`take_decode_ready`)
                // re-reads the candidate's state then, so a candidate that finished in
                // the gap is reported there even if its wake was already consumed.
                // (A terminally errored candidate is also watched here; the scan drops
                // it silently — one empty-set-priced scan, no spurious rebuild.)
                if decoded_successfully(candidate) {
                    self.sync_watch(owner, url, token, None);
                    return Some(candidate.clone());
                }
                self.sync_watch(owner, url, token, Some(candidate.id()))
            } else {
                // The candidate itself is shown: any watch from an earlier build is stale.
                self.sync_watch(owner, url, token, None)
            }
        } else {
            self.sync_watch(owner, url, token, None)
        };
        wake_for_watch(handle, fresh);
        shown
    }

    /// Reports (once per watch) that a pending candidate substituted over by a
    /// fallback has finished decoding successfully; poll folds this into its changed
    /// result so the view rebuilds and publishes the new image (see
    /// `pending_candidates`). The watch stays reported until its consumer re-reads
    /// the slot, so a retained/unrebuilt consumer does not cause repeated rebuilds.
    /// Watches whose slot vanished, changed token/image, or whose decode failed are
    /// dropped silently — the decode-error sweep owns retries.
    fn take_decode_ready(&self) -> bool {
        let mut pending = self.pending_candidates.borrow_mut();
        if pending.is_empty() { return false; }
        let slots = self.slots.borrow();
        #[cfg(not(target_arch = "wasm32"))]
        let now = rune::time::Instant::now();
        let mut changed = false;
        pending.retain(|key, watch| {
            let Some(slot) = slots.get(&key.url) else { return false; };
            if !key.token_matches(slot_token(slot)) { return false; }
            let Some(image) = slot.image.as_ref() else { return false; };
            if image.id() != key.id { return false; }
            // Check readiness/error before expiry: a candidate that became ready at or
            // after the watch age bound must still be reported (and applied), and an
            // errored candidate is not pending. Expiry only drops still-pending watches.
            if decoded_successfully(image) {
                if !watch.reported {
                    watch.reported = true;
                    changed = true;
                }
                true
            } else if image.error().is_some() {
                false
            } else {
                #[cfg(not(target_arch = "wasm32"))]
                if watch.expired(now) { return false; }
                #[cfg(target_arch = "wasm32")]
                {
                    watch.checks = watch.checks.saturating_add(1);
                    if watch.expired() { return false; }
                }
                true
            }
        });
        changed
    }

    fn needs_decode_wake(&self) -> bool {
        let pending = self.pending_candidates.borrow();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let now = rune::time::Instant::now();
            pending.values().any(|watch| !watch.reported && !watch.expired(now))
        }
        #[cfg(target_arch = "wasm32")]
        {
            pending.values().any(|watch| !watch.reported && !watch.expired())
        }
    }

    fn loaded(&self, url: &str) -> Option<Image> {
        self.loaded_for(None, url, None)
    }

    fn loaded_for(&self, handle: Option<&AppHandle<State>>, url: &str, owner: Option<&str>) -> Option<Image> {
        let mut slots = self.slots.borrow_mut();
        let slot = slots.get_mut(url)?;
        slot.used = self.touch();
        slot.generation = self.generation.get();
        slot.epoch = self.route_epoch.get();
        self.slot_view(handle, url, slot, owner)
    }

    /// Legacy boolean entry point (warm/lookahead callers): `ahead` asks are
    /// speculative lookahead, every other ask is a foreground `Visible` request.
    fn request(&self, handle: &AppHandle<State>, url: &str, ahead: bool) -> Option<Image> {
        self.request_prio(handle, url, image_priority_for(ahead))
    }

    fn request_prio(&self, handle: &AppHandle<State>, url: &str, priority: net::ImagePriority) -> Option<Image> {
        self.request_prio_for(handle, url, priority, None)
    }

    fn request_prio_for(&self, handle: &AppHandle<State>, url: &str, priority: net::ImagePriority, owner: Option<&str>) -> Option<Image> {
        // Diagnostic stages: artwork fully off except D, and D is foreground-only (no
        // speculative lookahead). Checked before any slot/queue work so no image pool spawns.
        if stage_art_off() || (stage() == 'd' && priority < net::ImagePriority::Visible) { return None; }
        #[cfg(not(target_arch = "wasm32"))]
        let mut retry_attempts = 0u8;
        // A retry whose deadline arrived reuses its slot in place (below) instead of
        // removing and recreating it, so the slot's last-good `prev` survives the retry.
        #[cfg(not(target_arch = "wasm32"))]
        let mut reuse_slot = false;
        // The class this ask will actually run at: the ask's own, raised to the
        // stored slot's class on a due retry (a weaker ask never downgrades — see
        // the admission gate below, which must judge the effective class, not the
        // asking one, or a speculative peek could defer a foreground slot's retry).
        #[cfg(not(target_arch = "wasm32"))]
        let mut effective_priority = priority;
        {
            let mut slots = self.slots.borrow_mut();
            if let Some(slot) = slots.get_mut(url) {
                slot.used = self.touch();
                slot.generation = self.generation.get();
                slot.epoch = self.route_epoch.get();
                #[cfg(not(target_arch = "wasm32"))]
                if slot.retry_at.is_some_and(|at| rune::time::Instant::now() >= at) {
                    retry_attempts = slot.retries.saturating_add(1);
                    if priority > slot.priority { slot.priority = priority; }
                    effective_priority = slot.priority;
                    reuse_slot = true;
                } else {
                    // A stronger ask upgrades a weaker (including retrying speculative)
                    // slot, in place and in the download queue; a weaker ask never
                    // downgrades a stronger slot.
                    if priority > slot.priority { slot.priority = priority; }
                    if slot.image.is_none() && slot.retry_at.is_none() && priority >= net::ImagePriority::Visible { net::promote_priority(url, priority); }
                    return self.slot_view(Some(handle), url, slot, owner);
                }
                #[cfg(target_arch = "wasm32")]
                return self.slot_view(Some(handle), url, slot, owner);
            }
        }
        #[cfg(target_arch = "wasm32")]
        let cache = self.cache.as_ref()?;
        #[cfg(not(target_arch = "wasm32"))]
        let cache = self.cache.as_ref();
        #[cfg(not(target_arch = "wasm32"))]
        if cache.is_none() {
            if reuse_slot {
                let mut slots = self.slots.borrow_mut();
                if let Some(slot) = slots.get_mut(url) {
                    let decode_failure = self.decode_retry_slots.borrow().get(url) == Some(&slot.token);
                    defer_refused_retry(slot, retry_attempts, decode_failure, rune::time::Instant::now());
                    self.retry_scan.set(true);
                    return self.slot_view(Some(handle), url, slot, owner);
                }
            }
            return None;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let image = cache.url(url, 0.0, 2.0);
            self.slots.borrow_mut().insert(url.to_string(), ImageSlot { image: Some(image.clone()), prev: None, used: self.touch(), generation: self.generation.get(), epoch: self.route_epoch.get() });
            let _ = (handle, priority, owner);
            Some(image)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = cache;
            // The visible set fills the budget on its own: stop admitting speculative
            // work instead of evicting anything on screen. Foreground asks (including
            // visible-owned ones) are never refused here.
            if effective_priority < net::ImagePriority::Visible && self.visible_bytes() >= prune_limits().0 {
                if reuse_slot {
                    // Refused admission must not drop a retrying slot (and its `prev`):
                    // push its deadline out instead, so it neither hot-loops `retry_due`
                    // nor loses its last-good image. A decode-failure retry keeps its
                    // longer decode backoff rather than shrinking to the queue backoff.
                    if let Some(slot) = self.slots.borrow_mut().get_mut(url) {
                        let decode_failure = self.decode_retry_slots.borrow().get(url) == Some(&slot.token);
                        defer_refused_retry(slot, retry_attempts, decode_failure, rune::time::Instant::now());
                        self.retry_scan.set(true);
                        return self.slot_view(Some(handle), url, slot, owner);
                    }
                    return None;
                }
                return None;
            }
            let token = self.touch();
            let mut display = None;
            if reuse_slot {
                // Reissue in place: rotate the token (a late callback from the failed
                // attempt must not apply), clear the retry deadline, and keep `prev`.
                // A still-healthy current image becomes `prev` now — `slot_display`
                // shows it while the replacement loads, exactly as the completion
                // path's `next_prev` would have kept it; an errored/pending current
                // is dropped, leaving the existing `prev` untouched.
                let mut slots = self.slots.borrow_mut();
                match slots.get_mut(url) {
                    Some(slot) => {
                        effective_priority = retry_slot_in_place(slot, token, retry_attempts, effective_priority, self.generation.get(), self.route_epoch.get());
                        self.decode_retry_slots.borrow_mut().remove(url);
                        display = self.slot_view(Some(handle), url, slot, owner);
                    }
                    None => {
                        self.decode_retry_slots.borrow_mut().remove(url);
                        slots.insert(url.to_string(), ImageSlot { image: None, prev: None, used: token, generation: self.generation.get(), epoch: self.route_epoch.get(), retry_at: None, retries: retry_attempts, priority: effective_priority, token });
                    }
                }
            } else {
                self.decode_retry_slots.borrow_mut().remove(url);
                self.slots.borrow_mut().insert(url.to_string(), ImageSlot { image: None, prev: None, used: token, generation: self.generation.get(), epoch: self.route_epoch.get(), retry_at: None, retries: retry_attempts, priority, token });
            }
            // A new slot has no candidate yet and skips `slot_view`; still clear this
            // consumer's watch from its previous URL so a late old candidate cannot
            // publish a stale transition for the owner after it switched URLs.
            self.sync_watch(owner, url, token, None);
            let key = url.to_string();
            // `image_prepared` hashes/converts the compressed bytes on the download
            // worker and carries the pool's current route generation itself (bumped
            // by `cancel_route_images` on route change), so no generation is passed
            // or re-checked here beyond the slot token below.
            let queued = net::image_prepared(handle, url.to_string(), effective_priority, move |s, prepared| {
                let mut loaded_prev_id = None;
                let loaded = {
                    let mut slots = s.images.slots.borrow_mut();
                    let mut loaded = None;
                    if let Some(slot) = slots.get_mut(&key).filter(|slot| slot.token == token) {
                        s.images.retry_scan.set(true);
                        // Apply the completion however the view generation has moved since
                        // the ask: the token guards only against a dropped-and-recreated
                        // slot, never against the passage of builds while still wanted.
                        slot.generation = s.images.generation.get();
                        slot.epoch = s.images.route_epoch.get();
                        slot.used = s.images.touch();
                        if let (Some(prepared), Some(cache)) = (prepared, s.images.cache.as_ref()) {
                            // Into the handle the cards show, unless it was used before.
                            let filling = s.images.filling.borrow().get(&key).filter(|f| f.shown.get() == 0.0).cloned();
                            let (image, filled) = match &filling {
                                Some(f) => prepared.load_into(cache, &f.pixels),
                                None => (prepared.load(cache), false),
                            };
                            if let (Some(f), true) = (&filling, filled) { f.shown.set(1.0); }
                            let blank = s.images.built_blank.borrow_mut().remove(&key);
                            // Art fetched ahead, that nothing on the page was built for, has nothing to rebuild either.
                            let waited = s.images.filling.borrow().contains_key(&key) || s.images.is_visible_url(&key);
                            if blank || (!filled && waited) { s.images.arrivals_need_redraw.set(true); }
                            // Keep the replaced healthy image as this URL's `prev`, so a
                            // later decode failure of the new bytes falls back to it
                            // (`slot_display`) instead of a placeholder. Only a healthy
                            // replaced image may take over `prev` (`next_prev`): a retry
                            // whose slot was emptied by the decode sweep, or replaced by
                            // an errored image, must not clobber the last-good `prev`.
                            let kept_prev = next_prev(slot.image.as_ref(), slot.prev.as_ref(), &image,
                                |img: &Image| decoded_successfully(img), |a: &Image, b: &Image| a.id() == b.id()).cloned();
                            loaded_prev_id = kept_prev.as_ref().map(|img| img.id());
                            slot.prev = kept_prev;
                            slot.image = Some(image.clone());
                            loaded = Some(image);
                        } else {
                            slot.retry_at = Some(rune::time::Instant::now() + std::time::Duration::from_secs(30));
                            s.images.arrivals_need_redraw.set(true);
                        }
                    }
                    loaded
                };
                if let Some(image) = &loaded {
                    // Arm from the old fallback before note_fallback refreshes it to
                    // this same image (a decoded completion still needs one re-check
                    // for a retained consumer whose builder did not run).
                    s.images.arm_completion_watches(Some(&s.handle), &key, token, image.id(), loaded_prev_id);
                    s.images.note_fallback_for_url(&key, image);
                }
            });
            if !queued {
                // Foreground queue full: keep the slot for a retry (`retry_due`) instead
                // of dropping it — a card that only asks from `on_visible` (which fires on
                // visibility transitions only) would otherwise stay a placeholder. A
                // speculative slot is likewise kept (with a retry deadline) when it
                // carries a last-good image/`prev`, so a full queue at retry time cannot
                // discard the fallback; only an empty speculative slot is dropped.
                let mut remove = false;
                {
                    let mut slots = self.slots.borrow_mut();
                    if let Some(slot) = slots.get_mut(url).filter(|slot| slot.token == token) {
                        if effective_priority < net::ImagePriority::Visible && slot.image.is_none() && slot.prev.is_none() {
                            remove = true;
                        } else {
                            slot.retry_at = Some(rune::time::Instant::now() + queue_retry_delay(retry_attempts));
                        }
                    }
                }
                if remove {
                    self.slots.borrow_mut().remove(url);
                    self.decode_retry_slots.borrow_mut().remove(url);
                    self.visible_dirty.set(true);
                } else {
                    self.retry_scan.set(true);
                }
            }
            display
        }
    }

    /// Re-asks slots whose retry came due (the image queue was full or a fetch
    /// failed), preserving each slot's priority, and returns how long poll should sleep
    /// until the next retry is due, if any pending. Queue-full retries back off from
    /// 250 ms up to 4 s and fetch failures retry after 30 s; retrying never drops the slot,
    /// so a visible card recovers after an outage longer than the fast window without
    /// scrolling or toggling visibility. Route changes drop empty slots
    /// (`on_route_change`) and `prune` bounds how many can remain.
    #[cfg(not(target_arch = "wasm32"))]
    fn retry_due(&self, handle: &AppHandle<State>) -> Option<std::time::Duration> {
        if !self.retry_scan.replace(false) { return None; }
        let now = rune::time::Instant::now();
        // Decode-failure sweep and due-retry scan share one pass over the slots (see `retry_sweep`).
        let (due, mut earliest, again) = {
            let mut slots = self.slots.borrow_mut();
            let mut decode_retry = self.decode_retry_slots.borrow_mut();
            retry_sweep(slots.iter_mut(), self.cache.as_ref(), &mut decode_retry, now)
        };
        if again { self.retry_scan.set(true); }
        // A fresh deadline set while issuing retries (queue full again) may beat the scanned one.
        for (url, priority) in due {
            self.request_prio(handle, &url, priority);
            let slots = self.slots.borrow();
            if let Some(slot) = slots.get(&url) {
                if slot.image.is_none() {
                    if let Some(at) = slot.retry_at { earliest = Some(earliest.map_or(at, |e| e.min(at))); }
                }
            }
        }
        let now = rune::time::Instant::now();
        earliest.map(|at| at.saturating_duration_since(now).max(std::time::Duration::from_millis(50)))
    }

    /// Drop empty artwork slots on a route change: retries and in-flight callbacks for the page
    /// being left must not keep occupying image queue capacity. Loaded images stay cached.
    /// The worker queue is purged too (`net::cancel_route_images`), so queued downloads for
    /// the page being left never start; downloads already running finish but their token
    /// guard finds no matching slot here.
    ///
    /// Also advances the route epoch and releases every visible owner: the old page's
    /// elements unmount without reliable `on_visible(false)` callbacks, so ownership is
    /// dropped here rather than leaked into the new route (a late callback from the old
    /// tree re-registers only until the stale-owner sweep, within two builds). Retained
    /// loaded slots keep their old epoch stamp, which puts them first in prune order.
    fn on_route_change(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        net::cancel_route_images();
        self.route_epoch.set(self.route_epoch.get().wrapping_add(1));
        self.visible.borrow_mut().clear();
        self.visible_urls.borrow_mut().clear();
        self.visible_dirty.set(false);
        self.fallback.borrow_mut().clear();
        self.pending_candidates.borrow_mut().clear();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.decode_retry_slots.borrow_mut().clear();
            self.retry_scan.set(true);
        }
        self.slots.borrow_mut().retain(|_, slot| slot.image.is_some());
    }

    #[cfg(target_arch = "wasm32")]
    fn retry_due(&self, _handle: &AppHandle<State>) -> Option<std::time::Duration> { None }

    /// Whether any artwork request is still in flight (asked for, neither loaded nor
    /// waiting to retry). Poll uses this to hold the waves still while a shelf is loading.
    fn any_pending(&self) -> bool {
        let slots = self.slots.borrow();
        slots.values().any(|slot| {
            if slot.image.is_some() { return false; }
            #[cfg(not(target_arch = "wasm32"))]
            if slot.retry_at.is_some() { return false; }
            true
        })
    }

    /// Drop cold handles periodically. Estimate decoded GPU storage including mip levels;
    /// pending and retrying requests are retained (the latter count against MAX_ENTRIES) until
    /// they load, the route changes, or prune drops them.
    fn prune(&self, now: f64) {
        // Measured per-platform cache limits: Windows keeps more decoded artwork than the
        // memory-constrained Android TV/phone targets; other platforms keep the original
        // generous bounds. Android prunes on the slow cadence too: at 1 s the 64 MiB budget
        // dropped handles every second while a page was still loading (2-31/s in the field
        // log), and each drop forced a re-fetch/re-decode when the card was drawn again.
        // The estimate is conservative (full mip chain, x6), so 96 MiB estimated is well
        // under that in placed atlas texels; MIN_KEEP is the hard floor either way.
        const PRUNE_INTERVAL: f64 = if cfg!(target_os = "windows") { 1.0 } else { 5.0 };
        if now - self.last_prune.get() < PRUNE_INTERVAL { return; }
        self.last_prune.set(now);
        {
            let slots = self.slots.borrow();
            // One whose picture was dropped stays, spent: a card still built with it needs a rebuild for the next.
            for (url, filling) in self.filling.borrow_mut().iter_mut() {
                if !slots.contains_key(url) { *filling = Filling { pixels: rune::Pixels::new(), shown: rune::Live::new(1.0) }; }
            }
            self.built_blank.borrow_mut().retain(|url| slots.contains_key(url));
        }
        let (budget, max_entries, min_keep) = prune_limits();
        let mut slots = self.slots.borrow_mut();
        // Common case: nothing to drop. Weigh the slots without cloning any URL or building entries.
        let (mut total, mut count) = (0u64, 0usize);
        for slot in slots.values() {
            #[cfg(not(target_arch = "wasm32"))]
            if slot.image.is_none() && slot.retry_at.is_none() && slot.prev.is_none() { continue; }
            total = total.saturating_add(slot_prune_weight(slot.image.as_ref(), slot.prev.as_ref(),
                image_decoded_weight, |a: &Image, b: &Image| a.id() == b.id()));
            count += 1;
        }
        if !prune_needed(total, count, budget, max_entries, min_keep) { return; }
        let visible_urls = self.visible_urls.borrow();
        let mut entries = Vec::with_capacity(count);
        for (url, slot) in slots.iter() {
            // Pending slots (never loaded, nothing to fall back to, retry not
            // scheduled) carry no decoded bytes and stay out of the prune set;
            // every other slot weighs current + `prev`, counted once (see
            // `slot_prune_weight`).
            #[cfg(not(target_arch = "wasm32"))]
            if slot.image.is_none() && slot.retry_at.is_none() && slot.prev.is_none() { continue; }
            let weight = slot_prune_weight(slot.image.as_ref(), slot.prev.as_ref(), image_decoded_weight, |a: &Image, b: &Image| a.id() == b.id());
            #[cfg(not(target_arch = "wasm32"))]
            let speculative = slot.priority < net::ImagePriority::Visible;
            #[cfg(target_arch = "wasm32")]
            let speculative = false;
            #[cfg(test)]
            PRUNE_ENTRIES_BUILT.with(|c| c.set(c.get() + 1));
            entries.push(PruneEntry {
                url: url.clone(),
                used: slot.used,
                generation: slot.generation,
                weight,
                visible: visible_urls.contains_key(url.as_str()),
                speculative,
                epoch: slot.epoch,
            });
        }
        drop(visible_urls);
        let victims = prune_victims_with_pin(&entries, self.generation.get(), self.route_epoch.get(), budget, max_entries, min_keep, prune_visible_pin());
        if victims.is_empty() { return; }
        let mut dropped = 0usize;
        for url in victims {
            if slots.remove(&url).is_some() {
                #[cfg(not(target_arch = "wasm32"))]
                self.decode_retry_slots.borrow_mut().remove(&url);
                dropped += 1;
            }
        }
        if dropped > 0 {
            self.visible_dirty.set(true);
            let left: u64 = entries.iter().filter(|e| slots.contains_key(&e.url)).map(|e| e.weight).sum();
            crate::trace::note_prune(dropped as u64);
            eprintln!("jasktv: image prune dropped {dropped} handles ({} left, ~{} MiB est)", slots.len(), left >> 20);
        }
    }
}

/// Per-slot facts `prune_victims` orders by. `visible` is explicit on-screen ownership
/// (see `Images::visible`), never inferred from build generation.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PruneEntry {
    url: String,
    used: u64,
    generation: u64,
    weight: u64,
    visible: bool,
    speculative: bool,
    epoch: u64,
}

/// `JASKTV_GPU_ONLY` (Astra experiment; on Android also `debug.jasktv.gpuonly`): only an
/// explicit `0` turns GPU-only poster decode off. Unset/`1`/anything else keeps the stock
/// `with_gpu_only(true)` the app has always used, so the default profile is unchanged.
fn parse_gpu_only(raw: Option<&str>) -> bool {
    !matches!(raw.map(str::trim), Some("0"))
}

fn gpu_only() -> bool {
    static GPU_ONLY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *GPU_ONLY.get_or_init(|| {
        #[cfg(target_arch = "wasm32")]
        let raw: Option<String> = None;
        #[cfg(not(target_arch = "wasm32"))]
        let raw = std::env::var("JASKTV_GPU_ONLY").ok();
        parse_gpu_only(raw.as_deref())
    })
}

/// `JASKTV_PRUNE_VISIBLE_PIN` (Astra experiment; on Android also `debug.jasktv.prunevis`):
/// only an explicit `0` lifts the never-evict-visible pin in `prune_victims_with_pin`.
/// Unset/`1`/anything else keeps the pin, so the default profile is unchanged.
fn parse_prune_visible_pin(raw: Option<&str>) -> bool {
    !matches!(raw.map(str::trim), Some("0"))
}

fn prune_visible_pin() -> bool {
    static PIN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PIN.get_or_init(|| {
        #[cfg(target_arch = "wasm32")]
        let raw: Option<String> = None;
        #[cfg(not(target_arch = "wasm32"))]
        let raw = std::env::var("JASKTV_PRUNE_VISIBLE_PIN").ok();
        parse_prune_visible_pin(raw.as_deref())
    })
}

#[cfg(test)]
thread_local! { static PRUNE_ENTRIES_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
thread_local! { static VISIBLE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
thread_local! { static RETRY_SLOTS_VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
thread_local! { static FALLBACK_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Whether the prune set is over budget or the entry cap; `min_keep` is a hard floor either way.
fn prune_needed(bytes: u64, count: usize, budget: u64, max_entries: usize, min_keep: usize) -> bool {
    count > min_keep && (bytes > budget || count > max_entries)
}

/// The per-platform cache limits shared by `Images::prune` (budget, entry cap, floor).
fn prune_limits() -> (u64, usize, usize) {
    const BUDGET: u64 = if cfg!(target_os = "windows") { 128 << 20 }
        else if cfg!(target_os = "android") { 96 << 20 } else { 256 << 20 };
    // Hundreds of channel logos weigh less than one backdrop: on a computer it is the weight that counts.
    const MAX_ENTRIES: usize = if cfg!(target_os = "windows") { 600 }
        else if cfg!(target_os = "android") { 160 } else { 384 };
    const MIN_KEEP: usize = if cfg!(target_os = "windows") { 32 }
        else if cfg!(target_os = "android") { 48 } else { 96 };
    (BUDGET, MAX_ENTRIES, MIN_KEEP)
}

/// The stable base of a visible owner key: the key with a trailing `|{url}` suffix
/// removed ("`card|logo|{url}`" -> "`card|logo`", "`card|{url}`" -> "`card`"). A key
/// that does not end with its URL is already a base and is returned unchanged.
fn owner_base_of<'a>(owner: &'a str, url: &str) -> &'a str {
    match owner.strip_suffix(url) {
        Some(base) if base.ends_with('|') => &base[..base.len() - 1],
        _ => owner,
    }
}

/// Picks what to display for a slot: the current image when healthy, else the previous
/// healthy image for the same URL, else the current image as-is (errored or not yet
/// loaded), preserving the old placeholder behaviour when nothing healthy exists.
fn pick_display<'a, T>(image: Option<&'a T>, prev: Option<&'a T>, healthy: impl Fn(&T) -> bool) -> Option<&'a T> {
    image.filter(|img| healthy(img))
        .or_else(|| prev.filter(|img| healthy(img)))
        .or(image)
}

/// Whether `image` has finished decoding successfully and can actually be shown.
/// A still-decoding handle has `error() == None` but paints nothing, so "no error"
/// alone must never let it replace (or be stored over) a last-good image: the
/// replacement is only published once it is ready, error-free and sized.
fn decoded_successfully(image: &Image) -> bool {
    image.is_ready() && image.error().is_none() && image.size().is_some()
}

fn slot_token(slot: &ImageSlot) -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    { slot.token }
    #[cfg(target_arch = "wasm32")]
    { let _ = slot; 0 }
}

/// Arms one coalesced wake for a freshly inserted decode watch. The view build has
/// no `Tx`, so this asks the event loop to run poll once; poll then either reports
/// the candidate decoded or schedules its bounded `wake_after` re-check. The host
/// coalesces repeated wakes to one woken poll.
fn wake_for_watch(handle: Option<&AppHandle<State>>, fresh: bool) {
    if fresh {
        if let Some(handle) = handle { handle.wake(); }
    }
}

/// Bounded re-check cadence while an unreported decode watch exists: even when the
/// decoder's own wake landed before the watch was registered (or was coalesced into
/// an already-running frame), poll re-reads the candidate at least this often until
/// it is decoded/errored. Coalesced to one wake per poll regardless of watch count.
const PENDING_DECODE_WAKE: std::time::Duration = std::time::Duration::from_millis(100);
/// Cap on how long an unreported decode watch may keep arming the 100 ms re-check
/// wake: a decoder stuck pending (never ready, never erroring) drops its watch then.
#[cfg(not(target_arch = "wasm32"))]
const PENDING_WATCH_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(10);
#[cfg(target_arch = "wasm32")]
const PENDING_WATCH_MAX_CHECKS: u32 = 120;

fn pending_decode_wake(needs: bool) -> Option<std::time::Duration> {
    needs.then_some(PENDING_DECODE_WAKE)
}

/// `slot_display` for real `Image` handles: healthy means decoded successfully (see
/// `decoded_successfully`), so a pending or errored current image yields to the
/// previous healthy image for the same URL; with neither healthy, the current
/// image is still returned as-is, preserving the old placeholder behaviour.
fn slot_display(image: &Option<Image>, prev: &Option<Image>) -> Option<Image> {
    pick_display(image.as_ref(), prev.as_ref(), |img: &Image| decoded_successfully(img)).cloned()
}

/// Reissues a retry-due slot in place for a fresh attempt (see `Images::request_prio`):
/// rotates the token so a late callback from the failed attempt cannot apply, clears
/// the retry deadline, advances the retry count, and keeps the slot's priority at
/// least as strong as both the stored and asking classes (returns that effective
/// priority). The last-good image is preserved across the retry: a current image
/// that decoded successfully becomes `prev` (shown by `slot_display` while the
/// replacement loads), and any other current image — errored (the decode sweep has
/// usually taken it already) or still pending — is dropped with `prev` untouched.
/// Removing and recreating the slot instead would discard `prev` on every retry.
#[cfg(not(target_arch = "wasm32"))]
fn retry_slot_in_place(slot: &mut ImageSlot, token: u64, retries: u8, priority: net::ImagePriority, generation: u64, epoch: u64) -> net::ImagePriority {
    slot.token = token;
    slot.used = token;
    slot.generation = generation;
    slot.epoch = epoch;
    slot.retry_at = None;
    slot.retries = retries;
    if priority > slot.priority { slot.priority = priority; }
    if let Some(old) = slot.image.take() {
        if decoded_successfully(&old) { slot.prev = Some(old); }
    }
    slot.priority
}

/// Pushes a due retry's deadline out after admission refused it (visible-budget or no cache),
/// keeping a decode-failure retry's longer decode backoff instead of shrinking it to
/// `queue_retry_delay`, and advancing the attempt counter as the other refusal paths do.
#[cfg(not(target_arch = "wasm32"))]
fn defer_refused_retry(slot: &mut ImageSlot, retry_attempts: u8, decode_failure: bool, now: rune::time::Instant) {
    slot.retry_at = Some(now + refused_retry_delay(decode_failure, retry_attempts));
    slot.retries = retry_attempts;
}

/// Backoff after a refused due retry: the normal queue backoff, or the longer decode-failure
/// backoff when the retry came from a decode failure.
#[cfg(not(target_arch = "wasm32"))]
fn refused_retry_delay(decode_failure: bool, attempts: u8) -> std::time::Duration {
    let queue = queue_retry_delay(attempts);
    if decode_failure { queue.max(decode_retry_delay(attempts)) } else { queue }
}

/// Which previous image a completed load keeps as the slot's `prev`: the replaced
/// current image only when it is healthy and not the image just loaded, otherwise
/// the existing `prev` unchanged. A decode-failure retry reaches completion with
/// no current image (the sweep took the errored one) or with an errored current
/// image; assigning unconditionally there clobbered the last-good `prev` with
/// `None` on the second failure, losing the fallback for good.
fn next_prev<'a, T>(current: Option<&'a T>, prev: Option<&'a T>, loaded: &T, healthy: impl Fn(&T) -> bool, same: impl Fn(&T, &T) -> bool) -> Option<&'a T> {
    current.filter(|old| healthy(old) && !same(old, loaded)).or(prev)
}

/// Decoded-weight estimate of one slot: current image plus `prev` counted once —
/// and only when `prev` is a different image, so a slot somehow holding the same
/// handle in both places is never double-counted against the prune budget.
fn slot_prune_weight<T>(image: Option<&T>, prev: Option<&T>, weight_of: impl Fn(&T) -> u64, same: impl Fn(&T, &T) -> bool) -> u64 {
    let weight = image.map_or(0, &weight_of);
    let prev_weight = prev.filter(|p| image.map_or(true, |img| !same(p, img))).map_or(0, &weight_of);
    weight.saturating_add(prev_weight)
}

/// Estimated decoded GPU bytes of `image` including mip levels (the prune estimate).
fn image_decoded_weight(image: &Image) -> u64 {
    image.size().map_or(2 << 20, |[w, h]| u64::from(w) * u64::from(h) * 16 / 3)
}

fn decrement_visible_url(urls: &mut HashMap<String, u32>, url: &str, by: u32) {
    let zero = match urls.get_mut(url) {
        Some(count) => { *count = count.saturating_sub(by); *count == 0 }
        None => false,
    };
    if zero { urls.remove(url); }
}

/// The handles `Images::prune` drops, in drop order. Currently visible-owned slots are
/// never victims, however far over budget they put the cache: when the visible set alone
/// exceeds the budget, speculative admission stops instead (`Images::request`) and the
/// cache simply runs over — a placeholder on screen is never the pressure valve.
/// Among the evictable, classes go in order: obsolete route epoch, unused speculative,
/// offscreen outside one generation of grace, then recent offscreen; within a class the
/// oldest last-access (`used`) goes first. Stops at `min_keep` total entries regardless:
/// the budget is soft when the active view itself needs the memory. Pure, for testing.
fn prune_victims(entries: &[PruneEntry], cur_gen: u64, cur_epoch: u64, budget: u64, max_entries: usize, min_keep: usize) -> Vec<String> {
    prune_victims_with_pin(entries, cur_gen, cur_epoch, budget, max_entries, min_keep, true)
}

/// `prune_victims` with the visible pin explicit: `pin_visible=false` (the
/// `JASKTV_PRUNE_VISIBLE_PIN=0` experiment only) makes visible-owned slots evictable
/// in the same class order; the pinned default above is the stock behaviour.
fn prune_victims_with_pin(entries: &[PruneEntry], cur_gen: u64, cur_epoch: u64, budget: u64, max_entries: usize, min_keep: usize, pin_visible: bool) -> Vec<String> {
    fn class(entry: &PruneEntry, cur_gen: u64, cur_epoch: u64) -> u8 {
        if entry.epoch < cur_epoch { 0 }
        else if entry.speculative { 1 }
        else if entry.generation < cur_gen.saturating_sub(1) { 2 }
        else { 3 }
    }
    let mut ordered: Vec<&PruneEntry> = entries.iter().filter(|entry| !pin_visible || !entry.visible).collect();
    // Of the pages left behind the backdrops go first: one is as much as fifty posters, which are what a page is seen to lack.
    let small = |e: &PruneEntry| e.weight <= 4 << 20;
    ordered.sort_by_key(|e| { let c = class(e, cur_gen, cur_epoch); (c, c == 0 && small(e), e.used) });
    let mut bytes: u64 = entries.iter().map(|e| e.weight).sum();
    let mut count = entries.len();
    let mut victims = Vec::new();
    for entry in ordered {
        if !prune_needed(bytes, count, budget, max_entries, min_keep) { break; }
        victims.push(entry.url.clone());
        bytes = bytes.saturating_sub(entry.weight);
        count -= 1;
    }
    victims
}

/// Backoff for a foreground image attempt that could not be queued: 250 ms doubling to 4 s,
/// then staying at 4 s (attempts saturate).
#[cfg(not(target_arch = "wasm32"))]
fn queue_retry_delay(attempts: u8) -> std::time::Duration {
    std::time::Duration::from_millis(250u64 << u32::from(attempts.min(4)))
}

/// Scheduling class for the legacy boolean `ahead` image API (see `net::ImagePriority`).
fn image_priority_for(ahead: bool) -> net::ImagePriority {
    if ahead { net::ImagePriority::Speculative } else { net::ImagePriority::Visible }
}

/// Backoff before re-requesting artwork whose decode failed (and whose poisoned cache
/// entry was evicted, see `Images::retry_due`): 5 s doubling to a 60 s cap, so a still-
/// corrupt body is re-fetched at most once a minute while the slot is retained, and a
/// fixed body recovers on its own. Attempts saturate (see `queue_retry_delay`).
#[cfg(not(target_arch = "wasm32"))]
fn decode_retry_delay(attempts: u8) -> std::time::Duration {
    std::time::Duration::from_secs((5u64 << u32::from(attempts.min(4))).min(60))
}

/// Badge lookups over the downloads list and the watchlist, keyed exactly as the old
/// per-card scans matched: titles by (is-episode-kind, tmdb), episodes by
/// (tmdb, season, episode), watchlist by (show, tmdb). Rebuilt by
/// `State::refresh_title_lookups` whenever `downloads` or `library.watchlist` is
/// replaced (their only assignment sites), so card builds never rescan either list.
#[derive(Default)]
struct TitleLookups {
    downloaded_titles: HashSet<(bool, i64)>,
    downloading_titles: HashSet<(bool, i64)>,
    downloaded_episodes: HashSet<(i64, i64, i64)>,
    downloading_episodes: HashSet<(i64, i64, i64)>,
    watchlist: HashSet<(bool, i64)>,
    any_done: bool,
}

fn build_title_lookups(downloads: &[DownloadItem], watchlist: &[Card]) -> TitleLookups {
    let mut lookups = TitleLookups::default();
    for d in downloads {
        let done = d.state == "done" && d.missing.is_none();
        let busy = d.state == "running" || d.state == "queued";
        if done { lookups.any_done = true; }
        let Some(tmdb) = d.tmdb else { continue };
        if done {
            lookups.downloaded_titles.insert((d.kind == "episode", tmdb));
            if let (Some(season), Some(episode)) = (d.season, d.episode) {
                lookups.downloaded_episodes.insert((tmdb, season as i64, episode as i64));
            }
        } else if busy {
            lookups.downloading_titles.insert((d.kind == "episode", tmdb));
            if let (Some(season), Some(episode)) = (d.season, d.episode) {
                lookups.downloading_episodes.insert((tmdb, season as i64, episode as i64));
            }
        }
    }
    lookups.watchlist = watchlist.iter()
        .filter_map(|c| c.tmdb.map(|tmdb| (c.show, tmdb)))
        .collect();
    lookups
}

// ---- cached filtered/sorted listings ----------------------------------------------------------------------------
//
// A view rebuild used to refilter, resort and deep-clone the whole Library catalogue (and
// refilter search results / the watchlist collection) on every key, hover return and live
// tick. `State` now keeps the last few listings as `Rc` payloads keyed by
// `ListingKey` (source revision + source identity + the exact filter/sort params), built by
// the pure `compute_*` passes below. A rebuild with unchanged inputs is a key comparison
// plus an `Rc` clone; any input change — a replaced source (the `listing_rev` bumps), a
// filter/sort/toggle press, a prefs flip — changes the key and recomputes exactly once, so
// no view can go stale. Card clones in a payload are made once per key, not per rebuild.

/// Cache-key kind tags; the packed `a`/`b`/`c` fields mean per kind:
/// FILTERABLE: `a` = type filter (0 all, 1 films, 2 shows).
/// SORTED: `a` = type filter, `c` = sort (0 recently added, 1 A–Z, 2 newest, 3 top rated),
/// plus `genres`/`match_all`.
/// SEARCH: `a` = scope (0 all, 1 owned, 2 playlists), `b` = type (0 all, 1 movies, 2 shows).
/// WATCHLIST/WATCHING: `a` = personal kind (0 all, 1 movies, 2 shows), `b` = personal sort.
const LIST_FILTERABLE: u8 = 0;
const LIST_SORTED: u8 = 1;
const LIST_SEARCH: u8 = 2;
const LIST_WATCHLIST: u8 = 3;
const LIST_WATCHING: u8 = 4;

/// Per-kind entry cap. Sorted/search/watchlist entries hold cloned cards (the bulk), so
/// they stay at two — enough for a sort/filter toggle round-trip; the index-only kinds
/// (filterable payloads are `u32` indexes, watching indexes likewise) keep four.
fn listing_cap(kind: u8) -> usize {
    match kind { LIST_FILTERABLE | LIST_WATCHING => 4, _ => 2 }
}

/// One listing's cache key. `src` is the source slice's (allocation pointer, length): a
/// second, cheap guard alongside `rev`, so a missed revision bump still misses whenever
/// the replacement allocation lands elsewhere (the common case).
#[derive(Clone, PartialEq, Eq, Debug)]
struct ListingKey {
    rev: u64,
    src: (usize, usize),
    kind: u8,
    a: u8,
    b: u8,
    c: u8,
    show_anime: bool,
    show_nsfw: bool,
    match_all: bool,
    genres: Vec<String>,
}

/// The payload built on a cache miss (before its key is attached).
struct ListingPayload {
    cards: std::rc::Rc<[Card]>,
    idx: std::rc::Rc<[u32]>,
    genre_counts: std::rc::Rc<[(String, usize)]>,
    lib_counts: [usize; 6],
}

impl ListingPayload {
    fn cards(cards: std::rc::Rc<[Card]>) -> Self {
        ListingPayload { cards, idx: Vec::new().into(), genre_counts: Vec::new().into(), lib_counts: [0; 6] }
    }
    fn indexes(idx: Vec<u32>) -> Self {
        ListingPayload { cards: Vec::new().into(), idx: idx.into(), genre_counts: Vec::new().into(), lib_counts: [0; 6] }
    }
}

/// One cached listing. Cloning is an `Rc` bump per payload, which is all a rebuild does.
#[derive(Clone)]
struct ListingEntry {
    key: ListingKey,
    cards: std::rc::Rc<[Card]>,
    idx: std::rc::Rc<[u32]>,
    genre_counts: std::rc::Rc<[(String, usize)]>,
    lib_counts: [usize; 6],
}

/// Bounded MRU listing cache (front = most recently used). Small on purpose: the payloads
/// are the memory, and a hit only needs the listing the current page is showing plus one
/// toggle back.
#[derive(Default)]
struct ListingCache {
    entries: Vec<ListingEntry>,
}

impl ListingCache {
    fn get(&mut self, key: &ListingKey) -> Option<ListingEntry> {
        let pos = self.entries.iter().position(|e| &e.key == key)?;
        if pos > 0 {
            let entry = self.entries.remove(pos);
            self.entries.insert(0, entry);
        }
        self.entries.first().cloned()
    }

    fn insert(&mut self, entry: ListingEntry) {
        let kind = entry.key.kind;
        self.entries.retain(|e| !(e.key.kind == kind && e.key == entry.key));
        self.entries.insert(0, entry);
        let cap = listing_cap(kind);
        let mut seen = 0;
        let mut i = 0;
        while i < self.entries.len() {
            if self.entries[i].key.kind == kind {
                seen += 1;
                if seen > cap {
                    self.entries.remove(i);
                    continue;
                }
            }
            i += 1;
        }
    }
}

/// The result of the filterable pass (see `compute_filterable`).
struct FilterableData {
    idx: Vec<u32>,
    genre_counts: Vec<(String, usize)>,
    lib_counts: [usize; 6],
}

/// Whether the Library's chosen chip keeps a title: 1 films, 2 shows, 3 not identified, 4 more than one copy.
fn type_kept(chip: u8, c: &Card) -> bool {
    match chip { 1 => !c.show, 2 => c.show, 3 => c.tmdb.is_none(), 4 => c.spare > 0, _ => true }
}

/// The one-walk filterable pass over a card source, exactly as the old `filterable_refs` +
/// genre-menu count + Library chip-count pass computed it: anime/NSFW visibility
/// (`visible_card`), the type filter (0 all, 1 films, 2 shows), the surviving source
/// indexes, genre counts over them (most common first, ties in first-seen order — the old
/// stable sort over a first-seen list), and the Library chip counts (all/movies/shows
/// visible under the toggles ignoring the type chip; each toggle's count ignoring its own
/// toggle but honouring the type chip and the other toggles). `unwatched` leaves out what was seen to the end.
fn compute_filterable(cards: &[Card], type_filter: u8, show_anime: bool, show_nsfw: bool, unwatched: bool) -> FilterableData {
    let mut idx: Vec<u32> = Vec::new();
    let mut genre_counts: Vec<(String, usize)> = Vec::new();
    let (mut all_visible, mut movies_visible, mut shows_visible, mut anime_count, mut nsfw_count) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut unwatched_count = 0;
    for (i, c) in cards.iter().enumerate() {
        let is_anime = c.anime();
        let shown = (show_anime || !is_anime) && (show_nsfw || !c.nsfw);
        if shown && !c.watched && type_kept(type_filter, c) { unwatched_count += 1; }
        if unwatched && c.watched { continue; }
        let visible = shown;
        if visible {
            all_visible += 1;
            if c.show { shows_visible += 1; } else { movies_visible += 1; }
        }
        if type_kept(type_filter, c) {
            if (show_nsfw || !c.nsfw) && is_anime { anime_count += 1; }
            if (show_anime || !is_anime) && c.nsfw { nsfw_count += 1; }
            if visible {
                idx.push(i as u32);
                for g in &c.genres {
                    match genre_counts.iter_mut().find(|(n, _)| n == g) {
                        Some((_, k)) => *k += 1,
                        None => genre_counts.push((g.clone(), 1)),
                    }
                }
            }
        }
    }
    genre_counts.sort_by(|a, b| b.1.cmp(&a.1));
    FilterableData {
        idx,
        genre_counts,
        lib_counts: [all_visible, movies_visible, shows_visible, anime_count, nsfw_count, unwatched_count],
    }
}

/// Genre filtering + sort over filterable indexes, exactly as the old `sorted_refs` did on
/// references (same predicates, same stable sorts — input order is source order, so ties
/// land identically). A–Z lowercases each title once via `sort_by_cached_key`.
fn compute_sorted_owned(cards: &[Card], idx: &[u32], genres: &[String], match_all: bool, sort: u8) -> Vec<u32> {
    let mut idx: Vec<u32> = idx.to_vec();
    if !genres.is_empty() {
        if match_all {
            idx.retain(|&i| genres.iter().all(|g| cards[i as usize].genres.contains(g)));
        } else {
            idx.retain(|&i| cards[i as usize].genres.iter().any(|g| genres.contains(g)));
        }
    }
    match sort {
        1 => idx.sort_by_cached_key(|&i| cards[i as usize].title_sort_key()),
        2 => idx.sort_by_key(|&i| -cards[i as usize].year.unwrap_or(0)),
        3 => idx.sort_by(|&a, &b| cards[b as usize].rating.unwrap_or(0.0).total_cmp(&cards[a as usize].rating.unwrap_or(0.0))),
        _ => idx.sort_by_key(|&i| -cards[i as usize].added),
    }
    idx
}

/// The search page's scope/type filter over the merged results, in result order (the old
/// inline predicate in `search_page`).
fn compute_search(cards: &[Card], scope: u8, ty: u8) -> Vec<u32> {
    cards.iter().enumerate().filter(|(_, c)| {
        (scope == 0 || (scope == 1) == c.owned)
            && (ty == 0 || (ty == 1 && !c.show) || (ty == 2 && c.show))
    }).map(|(i, _)| i as u32).collect()
}

/// The personal Watchlist collection's kind filter + sort, as the old inline pass did
/// (sort 0 keeps the saved order).
fn compute_watchlist(cards: &[Card], kind: u8, sort: u8) -> Vec<u32> {
    let mut idx: Vec<u32> = cards.iter().enumerate()
        .filter(|(_, c)| kind == 0 || c.show == (kind == 2))
        .map(|(i, _)| i as u32).collect();
    match sort {
        1 => idx.sort_by_cached_key(|&i| cards[i as usize].title_sort_key()),
        2 => idx.sort_by_key(|&i| std::cmp::Reverse(cards[i as usize].year.unwrap_or(0))),
        3 => idx.sort_by(|&a, &b| cards[b as usize].rating.unwrap_or(0.0).total_cmp(&cards[a as usize].rating.unwrap_or(0.0))),
        _ => {}
    }
    idx
}

/// The personal Continue-watching collection's kind filter + sort, as the old inline pass
/// did (sort 0 is recent activity). Returns indexes into the watching list.
fn compute_watching(items: &[Watching], kind: u8, sort: u8) -> Vec<u32> {
    let mut idx: Vec<u32> = items.iter().enumerate()
        .filter(|(_, item)| kind == 0 || item.card.show == (kind == 2))
        .map(|(i, _)| i as u32).collect();
    match sort {
        1 => idx.sort_by_cached_key(|&i| items[i as usize].name.to_lowercase()),
        2 => idx.sort_by_key(|&i| std::cmp::Reverse(items[i as usize].card.year.unwrap_or(0))),
        3 => idx.sort_by(|&a, &b| items[b as usize].card.rating.unwrap_or(0.0).total_cmp(&items[a as usize].card.rating.unwrap_or(0.0))),
        _ => idx.sort_by_key(|&i| std::cmp::Reverse(items[i as usize].updated_at)),
    }
    idx
}

/// A watch-history service's name as people write it.
pub(crate) fn service_name(service: &str) -> &'static str {
    match service { "trakt" => "Trakt", "simkl" => "Simkl", _ => crate::t!("Watch history") }
}

/// How long to wait before asking a watch-history sign-in again, from core's interval.
fn integration_interval(pending: Option<&serde_json::Value>) -> f64 {
    pending.and_then(|p| p["interval"].as_f64()).filter(|n| n.is_finite() && *n >= 1.0).unwrap_or(5.0).clamp(1.0, 60.0)
}

#[cfg(test)]
thread_local! {
    static TEST_POST_REPLY: std::cell::RefCell<Option<(String, Result<serde_json::Value, String>)>> = const { std::cell::RefCell::new(None) };
}

/// Stands in for one `post_keeping_error` answer on this test thread.
#[cfg(test)]
pub(crate) fn test_post_reply(path: &str, result: Result<serde_json::Value, String>) {
    TEST_POST_REPLY.with(|g| *g.borrow_mut() = Some((path.to_string(), result)));
}

/// Core's POST answer parsed as JSON whatever its HTTP status, so a 400's `{"error":…}` reaches the page.
#[cfg(not(target_arch = "wasm32"))]
fn send_reply(target: &str, body: &str) -> Result<serde_json::Value, String> {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
        ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(30))).http_status_as_error(false).build().into()
    });
    let mut response = agent.post(target).header("Content-Type", "text/plain").send(body.as_bytes()).map_err(|e| e.to_string())?;
    let bytes = response.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

/// A POST whose refusal body is kept, for the routes whose core says yes or no with 400 and `{"error":…}`.
fn post_keeping_error(handle: &AppHandle<State>, path: &str, body: String, unreachable: String,
    apply: impl FnOnce(&mut State, Result<serde_json::Value, String>, &mut Tx) + Send + 'static) {
    #[cfg(test)]
    {
        let fake = TEST_POST_REPLY.with(|g| {
            let mut g = g.borrow_mut();
            if g.as_ref().is_some_and(|(p, _)| p == path) { g.take().map(|(_, r)| r) } else { None }
        });
        if let Some(result) = fake {
            handle.update(move |s, tx| { s.enter(); apply(s, result, tx); });
            return;
        }
    }
    let handle = handle.clone();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let target = net::url(path);
        let spawned = std::thread::Builder::new().name("jasktv-reply".into()).spawn(move || {
            let result = send_reply(&target, &body).map_err(|_| unreachable);
            handle.update(move |s, tx| { s.enter(); apply(s, result, tx); });
        });
        if spawned.is_err() { /* the worker could not start; nothing to answer */ }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let target = net::url(path);
        wasm_bindgen_futures::spawn_local(async move {
            let result: Result<serde_json::Value, String> = async {
                use wasm_bindgen::JsCast;
                use wasm_bindgen_futures::JsFuture;
                let window = web_sys::window().ok_or_else(|| unreachable.clone())?;
                let init = web_sys::RequestInit::new();
                init.set_method("POST");
                init.set_body(&wasm_bindgen::JsValue::from_str(&body));
                let resp: web_sys::Response = JsFuture::from(window.fetch_with_str_and_init(&target, &init)).await
                    .map_err(|_| unreachable.clone())?.dyn_into().map_err(|_| unreachable.clone())?;
                let buf = JsFuture::from(resp.array_buffer().map_err(|_| unreachable.clone())?).await
                    .map_err(|_| unreachable.clone())?;
                serde_json::from_slice(&js_sys::Uint8Array::new(&buf).to_vec()).map_err(|_| unreachable.clone())
            }.await;
            handle.update(move |s, tx| { s.enter(); apply(s, result, tx); });
        });
    }
}

impl State {
    /// Says whose turn it is, where the app is on a page several times over (the website's scenes, demo.rs), each with a
    /// device's layout of its own. Called wherever something reaches the app: drawing, polling, keys and answers.
    #[inline]
    pub(crate) fn enter(&self) {
        #[cfg(all(target_arch = "wasm32", feature = "demo"))]
        demo::enter(self.scene);
    }

    pub fn signed_in(&self) -> bool { self.account.as_ref().is_none_or(|a| a.account != "signing_in") }

    /// Core is actually in the account (sync engaged): strictly `signed_in` — `standalone`,
    /// `signing_in` and empty are NOT signed in (a standalone core still works accountless,
    /// which `signed_in` above covers). Signing in is optional: everything loads without it,
    /// on local playlists and local records.
    pub fn in_account(&self) -> bool { self.account.as_ref().is_some_and(|a| a.account == "signed_in") }

    /// The one-time welcome: nothing configured yet (no playlists, no account, no hand-entered server), or just logged in
    /// to an account with nothing to watch from.
    pub fn welcome_shown(&self) -> bool {
        self.setup.is_some() || self.wants_source() || !self.prefs.welcomed && self.account.is_some() && !self.in_account()
            && self.playlists.as_ref().is_some_and(|p| p.is_empty()) && self.prefs.server_base.is_empty()
    }

    /// Logged in a moment ago, to an account that has no source yet. One that has goes straight in.
    pub fn wants_source(&self) -> bool { self.just_joined && self.in_account() && self.syncing.bare == Some(true) }

    fn mark_welcomed(&mut self) {
        self.just_joined = false;
        if !self.prefs.welcomed { self.prefs.welcomed = true; self.save_prefs_checked(); }
    }

    /// Opens the pair link from an incoming URL (Android App Link or custom link): once the
    /// account status is known this lands on Settings → Account & devices with the code filled and checked,
    /// the same screen as the in-app "Scan TV QR code" flow. `/open` opens the sign-in page unless it's signed in.
    /// Ignored for any foreign link.
    pub fn accept_open_url(&mut self, url: &str, tx: &mut Tx) {
        let trimmed = url.trim();
        #[cfg(windows)]
        if crate::tray::notice_clicked(self, trimmed, tx) { return; }
        if self.open_notice(trimmed, tx) { return; }
        if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) { return; }
        // A room link opens Watch together's join form, with the code from the link already in it.
        if let Some(code) = rooms::link_code(trimmed) {
            rooms::accept_link(self, &code, tx);
            self.handle.wake();
            return;
        }
        // A code to approve, or one a signed-in device is showing for this one to use.
        let pairs = trimmed.contains("/pair") && (trimmed.contains("c=") || trimmed.contains("#invite="));
        if !pairs && !just_opens(trimmed) { return; }
        self.pending_open_url = Some(trimmed.to_string());
        if self.account.is_some() {
            self.consume_pending_open_url(tx);
        } else {
            self.account_at = -10.0;
            self.check_account();
        }
    }

    fn consume_pending_open_url(&mut self, tx: &mut Tx) {
        let Some(url) = self.pending_open_url.take() else { return; };
        if just_opens(&url) {
            // Let in from the browser a moment ago, it may not have heard yet: `check_account` closes the page when it has.
            if self.show_sign_in { self.account_at = -10.0; self.check_account(); }
            else if !self.in_account() && self.play.is_none() { self.open_sign_in(); }
            self.handle.wake();
            return;
        }
        self.mark_welcomed();
        self.show_sign_in = false;
        self.stop_qr_scan();
        self.qr_for_server = false;
        self.approve_pending = None;
        self.open_settings(ui::settings::Page::Account, tx);
        // A code for this device to use puts it, and the playlists on it, on the account of whoever made the code. A link
        // can come from anyone, so it only fills the code in, for a press on Continue.
        match invitation(&url).filter(|_| !self.in_account()) {
            Some(code) => {
                self.approve_code_edit = TextEdit::new(&code);
                self.account_note = Some(crate::t!("This link puts this device, with its playlists, on the account of whoever sent it. Press Continue only if you know whose it is.").into());
            }
            None => self.route_qr_text(url),
        }
        self.handle.wake();
    }

    /// Opens Settings at one of its pages.
    pub(crate) fn open_settings(&mut self, page: ui::settings::Page, tx: &mut Tx) {
        self.select(Dest::Settings, tx);
        self.show_settings_page(Some(page), tx);
    }

    /// Turns to a page of Settings; None is a phone's list of them.
    pub(crate) fn show_settings_page(&mut self, page: Option<ui::settings::Page>, tx: &mut Tx) {
        self.stir(tx);
        if tx.text_focused() { tx.blur(); }
        let left = std::mem::replace(&mut self.settings_page, page);
        self.settings_form = None;
        self.adding_playlist = false;
        self.settings_remove = None;
        if page != Some(ui::settings::Page::Recordings) { self.rec.streams_open = false; self.rec.ask = None; }
        // What was said about the page being left. A note that comes with the page being opened is set after this.
        self.account_note = None;
        if matches!(page, Some(ui::settings::Page::Library | ui::settings::Page::Server)) { self.manage.opened(); }
        if page == Some(ui::settings::Page::Account) { self.load_account_devices(); self.account_at = -10.0; }
        if page == Some(ui::settings::Page::Sources) { self.load_debrid(); }
        self.page_scroll[self.scroll_slot()] = 0.0;
        tx.scroll_to_y("page", 0.0);
        // On a phone the page and the list replace each other, so a keyboard's place goes with them.
        if !ui::settings::beside() && tx.focus_visible() {
            match (page, left) {
                (Some(_), _) => tx.focus_when_shown("settings-back", true),
                (None, Some(p)) => tx.focus_when_shown(p.key(), true),
                _ => {}
            }
        }
    }

    /// Back within Settings: closes the open form, then goes to the list. False when there's nowhere to go back to.
    fn settings_back(&mut self, tx: &mut Tx) -> bool {
        if self.settings_form.take().is_some() | self.settings_remove.take().is_some() { return true; }
        if std::mem::take(&mut self.adding_playlist) { return true; }
        if self.settings_page == Some(ui::settings::Page::Recordings) && self.rec.streams_open { self.rec.streams_open = false; return true; }
        if self.settings_page == Some(ui::settings::Page::Recordings) && self.rec.ask.take().is_some() { return true; }
        if self.settings_page == Some(ui::settings::Page::Library) && self.manage.back() { return true; }
        if !ui::settings::beside() {
            if self.settings_page.is_none() { return false; }
            self.show_settings_page(None, tx);
            return true;
        }
        let key = self.settings_page.unwrap_or(ui::settings::Page::Account).key();
        // From the page to its line in the list, on a remote; from the list, out.
        if !ui::tv_layout() || tx.focused().is_none_or(|k| k.starts_with("settings-to-") || ui::is_tv_nav_focus(Some(k))) { return false; }
        tx.focus(key, true);
        true
    }

    pub(crate) fn load_account_devices(&mut self) {
        self.account_devices_asked += 1;
        let asked = self.account_devices_asked;
        net::get(&self.handle, "/account/devices", move |s: &mut State, r: Result<serde_json::Value, String>, _| {
            if s.account_devices_asked != asked { return; }
            // A server from before this answers with an error: the page does without the list.
            match r {
                Ok(v) if v["devices"].is_array() => {
                    s.set_premium(v["plan"]["active"] == true);
                    s.account_devices = Some(v);
                }
                Ok(_) => s.account_devices = None,
                Err(_) => {}
            }
        });
    }

    fn set_premium(&mut self, has: bool) {
        if self.prefs.premium != has { self.prefs.premium = has; self.save_prefs_checked(); }
    }

    /// Whether to show Premium's mark: the account's word, or what it last said until it's known to be signed in.
    pub(crate) fn premium(&self) -> bool { self.prefs.premium && (self.account.is_none() || self.in_account()) }

    /// Signs another device out of the account.
    pub(crate) fn remove_account_device(&mut self, id: String) {
        self.settings_remove = None;
        net::post_then(&self.handle, "/account/device-remove", serde_json::json!({ "id": id }).to_string(), |s: &mut State, r, _| {
            s.account_note = match r {
                Ok(v) if v["ok"] == true => None,
                Ok(v) => Some(v["error"].as_str().unwrap_or(crate::t!("Couldn’t sign that device out")).to_string()),
                Err(e) => Some(crate::tf!("app.couldntSignOutDevice", "error" => e)),
            };
            s.load_account_devices();
        });
    }

    pub fn open_sign_in(&mut self) {
        self.mark_welcomed();
        self.show_sign_in = true;
        // A fresh sign-in page starts clean: no stale approval/join state or error note.
        self.approve_pending = None;
        self.join_showing = None;
        self.sign_in_note = None;
        self.sign_up_open = false;
        // Ask for the current pairing code at once; poll keeps it fresh while the page is open.
        self.account_at = -10.0;
        self.check_account();
    }

    /// Opens the account server's page in a browser, where someone logs in or signs up, with this device's code so it's let
    /// in at the end.
    pub(crate) fn sign_in_online(&mut self, tx: &mut Tx) {
        // Without this device's code the page couldn't let it in.
        let Some(link) = self.account.as_ref().and_then(|a| a.pairing.as_ref()).map(|p| p.link.clone()) else { return };
        let page = sign_up_page(Some(&link));
        self.sign_up_open = tx.open_url(&page).is_ok();
        self.sign_in_note = (!self.sign_up_open).then(|| crate::tf!("app.couldntOpenBrowser", "address" => net::SIGN_UP_AT));
    }

    /// Back, out of signing in.
    pub(crate) fn sign_in_back(&mut self, tx: &mut Tx) {
        self.show_sign_in = false;
        if ui::tv_layout() || tx.focus_visible() { tx.focus_when_shown(Self::dest_nav_key(self.dest), true); }
    }

    /// Signs this device out. `keep`: what the account had stays on it, as this device's own.
    pub fn sign_out(&mut self, keep: bool) {
        net::post_then(&self.handle, "/account/logout", serde_json::json!({ "keep": keep }).to_string(), move |s: &mut State, r, tx| {
            // Always clear the local account state, whatever core answered: a failed or
            // unreachable logout must not leave this device believing it is signed in.
            // Core's logout clears locally and returns ok even if the account server
            // sign-out fails, so an error note here is the unusual path — keep it non-fatal.
            s.cached_preload_gen = s.cached_preload_gen.wrapping_add(1);
            s.account_epoch = s.account_epoch.wrapping_add(1);
            invalidate_home_scope(&mut s.home_in_flight, &mut s.homes, &mut s.stale_homes);
            s.account = None;
            s.account_devices = None;
            s.account_devices_asked += 1;
            s.set_premium(false);
            s.account_sync_until = 0.0;
            s.approve_pending = None;
            s.join_showing = None;
            s.sign_in_note = None;
            s.account_note = None;
            match r {
                Ok(v) if v["ok"] == true => if !keep { s.forget_account() },
                Ok(v) => s.account_note = Some(v["error"].as_str().unwrap_or(crate::t!("Couldn't sign out")).to_string()),
                Err(e) => s.account_note = Some(crate::tf!("app.couldntSignOut", "error" => e)),
            }
            s.someone_left();
            s.fence_enrolled_sync(false);
            s.check_account();
            s.load_playlists();
            s.load_settings_keys();
            s.load_home(0, tx.clock());
            s.load_home(1, tx.clock());
            s.load_library();
            s.load_owned();
            s.load_profiles();
            s.load_addons();
            s.load_servers();
            s.load_integrations();
            s.load_mdblist();
            s.load_reminders();
            // On TV, sign-out goes straight to re-authentication: the sign-in page (QR +
            // 8-digit pairing code), focused on its Back button. Phone/desktop keep the
            // normal Settings Account flow.
            if ui::tv_layout() {
                s.open_sign_in();
                tx.focus_when_shown("signin-back", true);
            }
        });
    }

    /// What the account that was left had, out of the app: the next person mustn't see it, meet its PIN or be given its keys.
    pub(crate) fn forget_account(&mut self) {
        self.someone_left();
        self.live = Default::default();
        self.ext.reset();
        (self.library, self.playlists, self.addons, self.servers, self.integrations, self.mdblist) = (None, None, None, None, None, None);
        self.server_pending = None;
        self.integration_pending = None;
        self.integration_busy = false;
        self.integration_poll_at = 0.0;
        self.integration_gen = self.integration_gen.wrapping_add(1);
        (self.server_note, self.integration_note, self.mdblist_note) = (None, None, None);
        self.server_password = TextEdit::new("").secure();
        self.server_token = TextEdit::new("").secure();
        self.server_address = TextEdit::new("");
        self.server_user = TextEdit::new("");
        self.server_secret_edit = TextEdit::new("").secure();
        self.server_addr_edit = TextEdit::new("");
        self.pair_code_edit = TextEdit::new("");
        self.approve_code_edit = TextEdit::new("");
        self.server_found.clear();
        self.server_kind = model::ServerKind::Jellyfin;
        self.tmdb_key_edit = TextEdit::new("").secure();
        self.omdb_key_edit = TextEdit::new("").secure();
        (self.tmdb_hint, self.omdb_hint) = (None, None);
        self.pl_name = TextEdit::new("");
        self.pl_url = TextEdit::new("");
        self.pl_user = TextEdit::new("");
        self.pl_pass = TextEdit::new("").secure();
        self.pl_mac = TextEdit::new("");
        self.adding_playlist = false;
        self.mdblist_key_edit = TextEdit::new("").secure();
        self.mdblist_hint = None;
        self.addon_edit = TextEdit::new("");
        self.addon_note = None;
        self.watching.clear();
        app_icon::tell(self);
        self.profiles.clear();
        let p = &mut self.prefs;
        p.pin.clear();
        p.hidden.clear();
        p.hidden_unlocked = false;
        p.tmdb_key.clear();
        p.omdb_key.clear();
        self.save_prefs_checked();
    }

    pub fn load_playlists(&mut self) {
        net::get(&self.handle, "/api/playlists", |s: &mut State, r: Result<Vec<model::PlaylistRow>, String>, _| {
            if let Ok(rows) = r { s.take_playlists(rows); }
        });
    }

    /// Other playlists than before have other channels: Live TV asks for them now, not in the minutes a page is good for.
    pub(crate) fn take_playlists(&mut self, rows: Vec<model::PlaylistRow>) {
        if self.playlists.as_ref().is_some_and(|had| *had != rows) { self.live.ask_again(); }
        self.playlists = Some(rows);
    }

    /// What is free to watch, which isn't shown beside a playlist unless it's asked for.
    /// That is the channels: a row of the films stays on Home until it's turned off.
    pub fn load_free(&mut self) {
        net::get(&self.handle, "/api/free", |s: &mut State, r: Result<model::Free, String>, _| if let Ok(f) = r { s.take_free(f); });
    }

    /// `what`: "on", all of it, or "channels", those in Live TV.
    pub fn set_free(&mut self, what: &'static str, on: bool) {
        net::post_then(&self.handle, "/api/free", serde_json::json!({ what: on }).to_string(), |s: &mut State, r, _| {
            if let Some(f) = r.ok().and_then(|v| serde_json::from_value(v).ok()) { s.take_free(f); }
        });
    }

    pub fn profile(&self) -> Option<&model::Profile> { self.profiles.iter().find(|p| p.active) }

    pub fn load_profiles(&mut self) {
        net::get(&self.handle, "/api/profiles", |s: &mut State, r: Result<serde_json::Value, String>, tx| if let Ok(v) = r { s.take_profiles(v, tx); });
    }

    /// Core's list. On another profile than before, what's about the last one goes and is asked for again.
    /// Every score core has read before, so that a card has its own from the first time it is drawn.
    fn load_known_scores(&self) {
        net::get(&self.handle, "/api/scores/known", |s: &mut State, r: Result<HashMap<String, String>, String>, tx| {
            for (title, score) in r.unwrap_or_default() {
                let Some((kind, Ok(id))) = title.split_once(':').map(|(k, id)| (k, id.parse::<i64>())) else { continue };
                s.card_imdb_scores.entry((kind == "show", id)).or_insert(Some(score).filter(|s| !s.is_empty()));
            }
            s.images.redraw_soon(tx);
        });
        net::get(&self.handle, "/api/anime/known", |s: &mut State, r: Result<HashMap<String, Option<i64>>, String>, tx| {
            for (title, score) in r.unwrap_or_default() {
                let Some((kind, Ok(id))) = title.split_once(':').map(|(k, id)| (k, id.parse::<i64>())) else { continue };
                s.anime_scores.entry((kind == "show", id)).or_insert(score);
            }
            s.images.redraw_soon(tx);
        });
    }

    fn take_profiles(&mut self, v: serde_json::Value, tx: &mut Tx) {
        let Ok(new) = serde_json::from_value::<Vec<model::Profile>>(v["profiles"].clone()) else { return };
        let on = |l: &[model::Profile]| l.iter().find(|p| p.active).map(|p| p.id.clone());
        let moved = !self.profiles.is_empty() && on(&self.profiles) != on(&new);
        self.profiles = new;
        self.take_subtitle_style(moved);
        // An old core's answer has no language field: with no cached choice there is nothing to apply or clear.
        let carries_language = v["profiles"].as_array().is_some_and(|all| all.iter().any(|p| p.get("language").is_some()));
        if carries_language || !self.prefs.profile_languages.is_empty() {
            self.apply_profile_language(&v, tx);
        }
        if !moved { return; }
        self.ext.reset_import();
        self.cached_preload_gen = self.cached_preload_gen.wrapping_add(1);
        invalidate_home_scope(&mut self.home_in_flight, &mut self.homes, &mut self.stale_homes);
        self.library = None;
        self.watching = vec![];
        app_icon::tell(self);
        self.open.clear();
        self.live = Default::default();
        self.forget_reminders();
        self.someone_left();
        self.integrations = None;
        self.integration_pending = None;
        self.integration_note = None;
        self.integration_busy = false;
        self.integration_poll_at = 0.0;
        self.integration_gen = self.integration_gen.wrapping_add(1);
        self.refresh_title_lookups();
        self.bump_listing_rev();
        if self.dest == Dest::Settings { self.load_integrations(); }
        self.load_home(0, tx.clock());
        self.load_home(1, tx.clock());
        self.load_library();
    }

    /// {use}, {remove}, or {id, name, colour} (api/profiles.rs).
    pub(crate) fn change_profile(&mut self, body: serde_json::Value) {
        if let Some(e) = &mut self.profile_edit { if e.busy { return; } e.busy = true; }
        // Gone to: chosen, or just made.
        let closes = body.get("use").is_some() || body.get("name").is_some() && body.get("id").is_none();
        net::post_then(&self.handle, "/api/profiles", body.to_string(), move |s: &mut State, r, tx| {
            match r {
                Ok(v) if v["error"].is_null() => { s.take_profiles(v, tx); s.profile_edit = None; if closes { s.account_open = false; } }
                r => if let Some(e) = &mut s.profile_edit { (e.busy, e.note) = (false, r.ok().and_then(|v| v["error"].as_str().map(str::to_owned)).or(Some(crate::t!("That didn’t work. Try again.").into()))); }
            }
            tx.instant();
        });
    }

    pub(crate) fn save_profile(&mut self) {
        let Some(e) = self.profile_edit.as_ref().filter(|e| !e.name.text.trim().is_empty()) else { return };
        let mut body = serde_json::json!({ "name": e.name.text.trim(), "colour": e.colour });
        if let Some(id) = &e.id { body["id"] = serde_json::json!(id); }
        self.change_profile(body);
    }

    pub fn load_addons(&mut self) { self.load_catalogs(); }

    /// Adds or removes a Stremio add-on, on every device of the account.
    pub fn addon_action(&mut self, action: &'static str, body: serde_json::Value) {
        if self.addon_busy { return; }
        self.addon_busy = true;
        self.addon_note = None;
        net::post_then(&self.handle, &format!("/api/addons/{action}"), body.to_string(), move |s: &mut State, r, tx| {
            s.addon_busy = false;
            let done = r.map_err(|_| crate::t!("Couldn’t reach the server. Try again.").to_string()).and_then(|v| match v["error"].as_str() {
                Some(e) => Err(e.to_string()),
                None => serde_json::from_value::<model::Addons>(v).map_err(|_| crate::t!("Couldn’t do that. Try again.").to_string()),
            });
            match done {
                Ok(a) => {
                    s.addons = Some(a);
                    if action == "add" { s.addon_edit = TextEdit::new(""); s.settings_form = None; s.set_up_added(ui::setup::Added::Addon, tx); }
                    s.load_home(0, tx.clock()); s.load_home(1, tx.clock());
                }
                Err(e) => { haptics::say(Feel::Refused); s.addon_note = Some(e); }
            }
        });
    }

    pub fn load_servers(&mut self) {
        net::get(&self.handle, "/api/media-servers", |s: &mut State, r: Result<serde_json::Value, String>, _| {
            if let Ok(v) = r { s.servers = Some(v); }
        });
    }

    pub fn discover_servers(&mut self) {
        if self.server_busy { return; }
        self.server_busy = true;
        self.server_kind = model::ServerKind::Jellyfin;
        self.server_note = Some(crate::t!("Looking for Jellyfin servers…").into());
        net::get(&self.handle, "/api/jellyfin/discover", |s: &mut State, r: Result<serde_json::Value, String>, _| {
            s.server_busy = false;
            match r {
                Ok(v) => {
                    s.server_found = v["servers"].as_array().cloned().unwrap_or_default();
                    s.server_note = Some(if s.server_found.is_empty() { crate::t!("No servers found. Enter an address below.") } else { crate::t!("Choose a server below.") }.into());
                }
                Err(_) => s.server_note = Some(crate::t!("Couldn't search the network. Enter an address below.").into()),
            }
        });
    }

    pub fn server_action(&mut self, kind: model::ServerKind, action: &'static str) {
        self.server_action_for(kind, action, None);
    }

    /// One media-server action, on the active form's fields. A server's own error is shown, never the token, password or address.
    pub fn server_action_for(&mut self, kind: model::ServerKind, action: &'static str, key: Option<String>) {
        if self.server_busy { return; }
        self.server_busy = true;
        self.server_kind = kind;
        self.server_check_at = self.clock + 4.0;
        let body = match action {
            "password" => serde_json::json!({"address": self.server_address.text.trim(), "username": self.server_user.text.trim(), "password": self.server_password.text}),
            "connect" => serde_json::json!({"address": self.server_address.text.trim(), "token": self.server_token.text}),
            _ => serde_json::json!({"address": self.server_address.text.trim(), "key": key}),
        }.to_string();
        let path = format!("/api/servers/{}/{action}", kind.origin());
        net::post_then(&self.handle, &path, body, move |s: &mut State, r, tx| {
            s.server_busy = false;
            // Asking whether a code was approved goes on by itself.
            if action != "quick-check" && !r.as_ref().is_ok_and(|v| v["error"].is_null()) { haptics::say(Feel::Refused); }
            match r {
                Ok(v) if v["error"].is_null() => {
                    let label = kind.label();
                    let waiting = v["code"].is_string();
                    let connected = v["connected"] == true;
                    let catalog_error = v["catalogError"].as_str().map(str::to_string);
                    if action == "quick-cancel" || action == "disconnect" {
                        if s.server_pending.as_ref().is_some_and(|(k, _)| *k == kind) { s.server_pending = None; }
                    }
                    if action == "quick-cancel" { s.server_note = None; }
                    else if waiting {
                        // A poll's status has no instructions; keep those from the start of this sign-in.
                        let held = match s.server_pending.take() {
                            Some((k, mut old)) if k == kind && action == "quick-check" => { if let Some(code) = v["code"].as_str() { old["code"] = serde_json::json!(code); } old }
                            _ => v,
                        };
                        s.server_note = Some(held["instructions"].as_str().filter(|t| !t.trim().is_empty()).map(str::to_string)
                            .unwrap_or_else(|| crate::tf!("app.approveCodeIn", "server" => label)));
                        s.server_pending = Some((kind, held));
                    } else if action == "disconnect" {
                        s.server_note = Some(crate::tf!("app.disconnected", "name" => label));
                        s.load_owned(); s.load_library(); s.load_home(0, tx.clock()); s.load_home(1, tx.clock());
                    } else if connected {
                        s.server_password = TextEdit::new("").secure();
                        s.server_token = TextEdit::new("").secure();
                        s.server_pending = None;
                        if matches!(action, "password" | "quick-check" | "connect") { s.settings_form = None; }
                        s.server_note = Some(catalog_error.unwrap_or_else(|| crate::tf!("app.connected", "name" => label)));
                        if matches!(action, "password" | "quick-check" | "connect") { s.set_up_added(ui::setup::Added::Server(kind), tx); }
                        s.load_owned(); s.load_library(); s.load_home(0, tx.clock()); s.load_home(1, tx.clock());
                    }
                    s.load_servers();
                    if action == "refresh" { s.load_owned(); s.load_library(); s.load_home(0, tx.clock()); s.load_home(1, tx.clock()); }
                }
                Ok(v) => s.server_note = Some(v["error"].as_str().unwrap_or(crate::t!("Couldn't connect.")).to_string()),
                Err(_) => s.server_note = Some(crate::tf!("app.couldntConnectTo", "server" => kind.label())),
            }
        });
    }

    pub fn load_integrations(&mut self) {
        let turn = self.integration_gen;
        net::get(&self.handle, "/api/integrations", move |s: &mut State, r: Result<serde_json::Value, String>, _| {
            if s.integration_gen == turn {
                if let Ok(v) = r { s.integrations = Some(v); }
            }
        });
    }

    /// One Trakt or Simkl action on the active profile; sign-in codes wait in `integration_pending` until approved.
    pub fn integration_action(&mut self, service: &'static str, action: &'static str) {
        if self.integration_busy { return; }
        self.integration_busy = true;
        let turn = self.integration_gen;
        let unreachable = crate::t!("Couldn’t reach watch history. Try again.").to_string();
        post_keeping_error(&self.handle, &format!("/api/integrations/{service}/{action}"), "{}".into(), unreachable, move |s: &mut State, r, _| {
            if s.integration_gen != turn { return; }
            s.integration_busy = false;
            s.integration_reply(service, action, r);
        });
    }

    /// The answer to one Trakt or Simkl action; a refused poll ends its wait and a failed one waits an interval before asking again.
    pub(crate) fn integration_reply(&mut self, service: &'static str, action: &'static str, r: Result<serde_json::Value, String>) {
        match r {
            Ok(v) if v["error"].is_null() => match action {
                "start" => {
                    self.integration_poll_at = self.clock + integration_interval(Some(&v));
                    let mut held = v.clone();
                    held["service"] = serde_json::json!(service);
                    self.integration_pending = Some(held);
                    self.integration_note = None;
                }
                "poll" if v["state"] == "connected" => {
                    self.integration_pending = None;
                    self.integration_note = Some(crate::tf!("app.connected", "name" => service_name(service)));
                    self.load_integrations();
                }
                "poll" => {
                    if let (Some(held), Some(code)) = (self.integration_pending.as_mut(), v["code"].as_str()) { held["code"] = serde_json::json!(code); }
                    self.integration_poll_at = self.clock + integration_interval(self.integration_pending.as_ref());
                }
                "cancel" => { self.integration_pending = None; self.integration_note = None; }
                "disconnect" => {
                    if self.integration_pending.as_ref().and_then(|p| p["service"].as_str()) == Some(service) { self.integration_pending = None; }
                    self.integration_note = Some(crate::tf!("app.disconnected", "name" => service_name(service)));
                    self.load_integrations();
                }
                "sync" => { self.integration_note = Some(crate::t!("Syncing watch history…").into()); self.load_integrations(); }
                _ => {}
            },
            Ok(v) => {
                self.integration_note = Some(v["error"].as_str().filter(|e| !e.trim().is_empty()).unwrap_or(crate::t!("That didn’t work. Try again.")).to_string());
                if action == "poll" {
                    self.integration_poll_at = self.clock + integration_interval(self.integration_pending.as_ref());
                    self.integration_pending = None;
                }
            }
            Err(e) => {
                self.integration_note = Some(e);
                if action == "poll" { self.integration_poll_at = self.clock + integration_interval(self.integration_pending.as_ref()); }
            }
        }
    }

    pub fn load_mdblist(&mut self) {
        net::get(&self.handle, "/api/mdblist", |s: &mut State, r: Result<serde_json::Value, String>, _| {
            if let Ok(v) = r { s.mdblist = Some(v); }
        });
    }

    /// A list switched on or off on Home: core keeps the choice and the shelves, and Home is asked again.
    pub fn set_mdblist_row(&mut self, id: i64, on: bool) {
        if self.mdblist_busy { return; }
        self.mdblist_busy = true;
        self.mdblist_note = None;
        let unreachable = crate::t!("MDBList didn’t accept that. Try again.").to_string();
        post_keeping_error(&self.handle, "/api/mdblist/lists", serde_json::json!({"id": id, "on": on}).to_string(), unreachable, |s, r, _| {
            s.mdblist_busy = false;
            s.mdblist_reply(r);
        });
    }

    pub fn mdblist_reply(&mut self, r: Result<serde_json::Value, String>) {
        match r {
            Ok(v) if v.get("key").is_some() && v.get("lists").is_some() => {
                // A 200 with key and lists has saved the switch; `error` is core's standing fetch note, shown from the state below it.
                self.mdblist = Some(v);
                self.mdblist_note = None;
                self.load_home(0, self.clock);
                self.load_home(1, self.clock);
            }
            Ok(v) => self.mdblist_note = Some(v["error"].as_str().filter(|e| !e.trim().is_empty()).unwrap_or(crate::t!("MDBList didn’t accept that.")).to_string()),
            Err(e) => self.mdblist_note = Some(if e.trim().is_empty() { crate::t!("MDBList didn’t accept that. Try again.").to_string() } else { e }),
        }
    }

    pub fn save_mdblist_key(&mut self) {
        let key = self.mdblist_key_edit.text.trim().to_string();
        let body = serde_json::json!({ "mdblistKey": &key }).to_string();
        net::post_then(&self.handle, "/api/settings", body, move |s: &mut State, r, tx| {
            match r {
                Ok(_) => {
                    s.mdblist_key_edit = TextEdit::new("").secure();
                    s.settings_form = None;
                    s.account_note = Some(if key.is_empty() { crate::t!("MDBList key removed.") } else { crate::t!("MDBList key saved.") }.into());
                    s.load_settings_keys();
                    s.load_mdblist();
                    s.load_home(0, tx.clock()); s.load_home(1, tx.clock());
                }
                Err(e) => s.account_note = Some(crate::tf!("app.couldntSaveKeyCurly", "error" => e)),
            }
        });
    }

    pub fn load_settings_keys(&mut self) {
        // One latest-answer guard: an older /api/settings reply must not overwrite a newer one.
        self.enrolled_request = self.enrolled_request.wrapping_add(1);
        let request = self.enrolled_request;
        net::get(&self.handle, "/api/settings", move |s: &mut State, r: Result<serde_json::Value, String>, _| {
            if s.enrolled_request != request { return; }
            if let Ok(v) = r {
                s.tmdb_hint = (v["tmdbKey"]["set"] == true)
                    .then(|| format!("••••{}", v["tmdbKey"]["last4"].as_str().unwrap_or("")));
                s.omdb_hint = (v["omdbKey"]["set"] == true)
                    .then(|| format!("••••{}", v["omdbKey"]["last4"].as_str().unwrap_or("")));
                s.mdblist_hint = (v["mdblistKey"]["set"] == true)
                    .then(|| format!("••••{}", v["mdblistKey"]["last4"].as_str().unwrap_or("")));
                // Transfer keys this device holds to a connected core that has none (the
                // accountless hand-off: a key entered for the embedded core reaches your
                // standalone server). Signed-in cores receive keys as synced records instead,
                // so don't push there and fight a deliberate removal.
                if !s.in_account() {
                    if v["tmdbKey"]["set"] != true && !s.prefs.tmdb_key.is_empty() {
                        let body = serde_json::json!({ "tmdbKey": s.prefs.tmdb_key.clone() }).to_string();
                        net::post_then(&s.handle, "/api/settings", body, |s, _, _| s.load_settings_keys());
                    }
                    if v["omdbKey"]["set"] != true && !s.prefs.omdb_key.is_empty() {
                        let body = serde_json::json!({ "omdbKey": s.prefs.omdb_key.clone() }).to_string();
                        net::post_then(&s.handle, "/api/settings", body, |s, _, _| s.load_settings_keys());
                    }
                }
                // A GET sent while a write is in flight can reflect the state before that
                // write. Only the write's response may acknowledge pending local changes.
                if s.enrolled_inflight { return; }
                let values = v["values"].clone();
                s.apply_enrolled(&values);
                // Anything core doesn't hold yet or that changed locally while the reply was
                // in flight enrols now; before this first answer enrol_prefs is a no-op so
                // untouched local defaults can't overwrite account settings.
                s.enrol_prefs();
            }
        });
    }

    /// Asks the connected core who it is (/health): name, version, account state, for the Server page.
    /// An unreachable server records an explicit marker so the page can say so instead of loading forever.
    pub fn load_server_health(&mut self) {
        net::get(&self.handle, "/health", |s: &mut State, r: Result<serde_json::Value, String>, _| {
            s.server_health = Some(r.unwrap_or_else(|_| serde_json::json!({ "unreachable": true })));
        });
    }

    /// Servers on this network, as the embedded core discovered them (mDNS announcements).
    pub fn load_discovered(&mut self) {
        net::get(&self.handle, "/api/discovered", |s: &mut State, r: Result<serde_json::Value, String>, _| {
            if let Ok(serde_json::Value::Array(a)) = r {
                s.discovered = a.iter().filter_map(|e| Some((e["name"].as_str()?.to_string(), e["url"].as_str()?.to_string()))).collect();
            }
        });
    }

    /// Tapping a discovered server: fill its address and ask it to show a pairing code (which only
    /// ever appears on that server's own panel/screen — entering it below completes the pairing).
    pub fn select_peer_server(&mut self, url: String, name: String) {
        self.server_addr_edit = rune::TextEdit::new(&url);
        let note_name = name.clone();
        net::post_then(&self.handle, &format!("{url}/pair-begin"), "{}".into(), move |s, r, _| {
            match r {
                Ok(_) => s.account_note = Some(crate::tf!("app.showingPairingCode", "name" => note_name)),
                Err(e) => s.account_note = Some(crate::tf!("app.couldntReachPairing", "name" => note_name, "error" => e)),
            }
        });
    }

    /// The settings every device of the account shares, as st records ("desktop." is only what they were first called:
    /// phones and TVs use the same). The session's unlock of what is hidden never enrols.
    fn enrolled_map(&self) -> serde_json::Map<String, serde_json::Value> {
        prefs::enrolled_map(&self.prefs)
    }

    /// Fences the shared-settings sync when the server or account identity changes: stale replies
    /// are ignored, pending local changes from the old scope are dropped, and pre-existing local
    /// values aren't seeded into the new account/server unless the user changes them there.
    fn fence_enrolled_sync(&mut self, allow_seed: bool) {
        self.enrolled_request = self.enrolled_request.wrapping_add(1);
        self.enrolled_scope = self.enrolled_scope.wrapping_add(1);
        self.enrolled_inflight = false;
        self.enrolled_cache = None;
        self.enrolled_dirty.clear();
        self.enrolled_seed = allow_seed;
    }

    fn save_prefs_checked(&mut self) {
        let saved = self.prefs.try_save();
        self.prefs_note = saved.err().map(|e| crate::tf!("app.settingsCantSave", "error" => e));
    }

    /// Sends the enrolled settings that differ from what core's last actual reply holds (one st
    /// record each; core queues them locally while signed out and seeds the account on sign-in).
    /// Never updates the cache optimistically: pending changes stay dirty until core echoes them,
    /// and a failed POST is retried on the next `/api/settings` reply.
    fn enrol_prefs(&mut self) {
        if self.enrolled_inflight { return; }
        let Some(cache) = self.enrolled_cache.clone() else { return };
        // A locally changed value that already matches core semantically (e.g. an older
        // alias spelling) needs no POST and must stop shadowing later remote updates.
        for key in prefs::ENROLLED_KEYS {
            let matches = self.enrolled_dirty.contains(key)
                && cache.get(key).is_some_and(|remote| prefs::enrolled_value_matches(key, &self.prefs, remote));
            if matches { self.enrolled_dirty.remove(key); }
        }
        let diff = prefs::enrolled_diff(&self.prefs, &cache, &self.enrolled_dirty, self.enrolled_seed);
        if diff.is_empty() { return; }
        self.enrolled_inflight = true;
        self.enrolled_request = self.enrolled_request.wrapping_add(1);
        let scope = self.enrolled_scope;
        let posted = prefs::enrolled_map(&self.prefs);
        net::post_then(&self.handle, "/api/settings", serde_json::Value::Object(diff).to_string(), move |s: &mut State, result, _| {
            if s.enrolled_scope != scope { return; }
            s.enrolled_inflight = false;
            // Invalidate GETs started while this write was pending, even if they arrive later.
            s.enrolled_request = s.enrolled_request.wrapping_add(1);
            if let Ok(reply) = result {
                s.apply_enrolled(&reply["values"]);
                // Send a newer local edit, but don't spin on a server that echoes stale data.
                if prefs::enrolled_map(&s.prefs) != posted { s.enrol_prefs(); }
            }
            // On failure leave dirty values intact; the next settings refresh retries them.
        });
    }

    /// Applies the enrolled settings core holds (account or local-pending) into this device's prefs.
    /// Locally changed keys (see `enrolled_dirty`) win over a late reply until core actually echoes
    /// them; omitted/null keys count as echoed deletions.
    fn apply_enrolled(&mut self, values: &serde_json::Value) {
        let Some(obj) = values.as_object() else { return };
        let raw: serde_json::Map<String, serde_json::Value> = obj
            .iter()
            .filter(|(k, _)| prefs::ENROLLED_KEYS.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let before = self.prefs.clone();
        let _ = prefs::apply_enrolled_response(&mut self.prefs, &mut self.enrolled_dirty, &mut self.enrolled_cache, &raw);
        self.prefs.normalize();
        let changed = self.prefs != before;
        if changed {
            ui::set_glass(self.prefs.glass);
            haptics::set(self.prefs.haptics);
            self.apply_size();
            self.save_prefs_checked();
        }
    }

    pub fn add_playlist(&mut self) {
        let kind = ["XTREAM", "M3U", "STALKER"][self.pl_kind as usize];
        let mut body = serde_json::json!({ "kind": kind, "name": self.pl_name.text.trim(), "url": self.pl_url.text.trim() });
        match kind {
            "XTREAM" => { body["username"] = self.pl_user.text.trim().into(); body["password"] = self.pl_pass.text.clone().into(); }
            "STALKER" => { body["macAddress"] = self.pl_mac.text.trim().into(); }
            _ => {}
        }
        if self.playlist_busy { return; }
        (self.playlist_busy, self.playlist_note) = (true, None);
        net::post_then(&self.handle, "/api/playlists/add", body.to_string(), |s: &mut State, r, tx| {
            haptics::answered(&r);
            s.playlist_busy = false;
            match r {
                Ok(v) if v["ok"] == true => {
                    s.playlist_added = v["uid"].as_str().map(str::to_owned);
                    s.pl_name = TextEdit::new(""); s.pl_url = TextEdit::new(""); s.pl_user = TextEdit::new("");
                    s.pl_pass = TextEdit::new("").secure(); s.pl_mac = TextEdit::new("");
                    s.adding_playlist = false;
                    s.playlist_note = Some(crate::t!("Playlist added. Its lists are loading.").into());
                    s.set_up_added(ui::setup::Added::Playlist, tx);
                    s.load_playlists();
                    s.load_free();
                    s.load_home(0, tx.clock()); s.load_home(1, tx.clock());
                }
                Ok(v) => s.playlist_note = Some(v["error"].as_str().unwrap_or(crate::t!("Couldn't add that playlist")).to_string()),
                Err(e) => { eprintln!("jasktv: add playlist: {e}"); s.playlist_note = Some(crate::t!("Couldn’t add that playlist. Try again.").into()); }
            }
        });
    }

    pub fn set_playlist_enabled(&mut self, uid: String, enabled: bool) {
        let body = serde_json::json!({ "enabled": enabled }).to_string();
        net::post_then(&self.handle, &format!("/api/playlists/{}/enabled", enc(&uid)), body, |s: &mut State, r, _| {
            s.playlist_note = refusal(r, |e| crate::tf!("app.couldntChangePlaylist", "error" => e));
            s.load_playlists();
        });
    }

    pub fn remove_playlist(&mut self, uid: String) {
        net::post_then(&self.handle, &format!("/api/playlists/{}/remove", enc(&uid)), "{}".to_string(), |s: &mut State, r, tx| {
            s.playlist_note = refusal(r, |e| crate::tf!("app.couldntRemovePlaylist", "error" => e));
            s.load_playlists();
            s.load_home(0, tx.clock()); s.load_home(1, tx.clock()); s.load_library();
        });
    }

    /// Pairs this device with the standalone server at the entered address using a code that
    /// server is showing: the exchange returns a per-client token (used like the access secret
    /// from then on) and the LAN mesh key, which is handed to the embedded core first (while it
    /// is still the connection), then the manual-server pointer switches to the new server.
    pub fn pair_with_code(&mut self) {
        let base = self.server_addr_edit.text.trim().trim_end_matches('/').to_string();
        let code = self.pair_code_edit.text.trim().to_string();
        if base.is_empty() || code.is_empty() {
            self.account_note = Some(crate::t!("Enter the server address and the pairing code it is showing.").into());
            return;
        }
        let body = serde_json::json!({ "code": code, "name": "Rune", "kind": "desktop" }).to_string();
        let url = format!("{base}/pair");
        net::post_then(&self.handle, &url, body, move |s, r, _| {
            match r {
                Ok(v) => {
                    let token = v["token"].as_str().unwrap_or("").to_string();
                    let mesh = v["meshKey"].as_str().unwrap_or("").to_string();
                    if token.is_empty() || mesh.is_empty() {
                        s.account_note = Some(crate::t!("The server answered but gave no token or mesh key.").into());
                        return;
                    }
                    let mbody = serde_json::json!({ "key": mesh }).to_string();
                    net::post_then(&s.handle, "/api/pair-mesh", mbody, move |s, _, tx| {
                        s.set_manual_server_at(base.clone(), token, tx.clock());
                        s.pair_code_edit = TextEdit::new("");
                        s.settings_form = None;
                        let name = v["name"].as_str().unwrap_or(crate::t!("your server"));
                        s.account_note = Some(crate::tf!("app.pairedWith", "name" => name));
                    });
                }
                Err(e) => s.account_note = Some(crate::tf!("app.couldntPair", "error" => e)),
            }
        });
    }

    /// Mints a join invitation on this device's embedded core and shows its QR: another device
    /// scans it (or types the code) to sign in through this device's approval.
    pub fn show_join_qr(&mut self) {
        net::post_then(&self.handle, "/account/invite-start", "{}".into(), move |s, r, _| {
            match r {
                Ok(v) if v["error"].as_str().is_none() => {
                    let code = v["code"].as_str().unwrap_or("").to_string();
                    let qr: Vec<String> = v["qr"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                    s.join_showing = Some((code, qr, s.clock + 600.0));
                    s.join_poll_at = 0.0;
                    s.approve_pending = None;
                    s.account_note = None;
                }
                Ok(v) => s.account_note = Some(v["error"].as_str().unwrap_or(crate::t!("couldn't start an invitation")).to_string()),
                Err(e) => s.account_note = Some(crate::tf!("app.couldntShowSignInQr", "error" => e)),
            }
        });
    }

    /// Cancels the join invitation being shown (if any) on the server and locally.
    pub fn cancel_join(&mut self) {
        let Some((code, _, _)) = self.join_showing.take() else { return };
        self.approve_pending = None;
        let body = serde_json::json!({ "code": code }).to_string();
        net::post_then(&self.handle, "/account/invite-cancel", body, |_, _, _| {});
    }

    /// Claims an invitation scanned from another device: this device's pending sign-in code is
    /// bound to it, and that device approves from its own Settings.
    pub fn join_scan_claim(&mut self, server: String, code: String) {
        let _ = server;
        let body = serde_json::json!({ "code": code }).to_string();
        net::post_then(&self.handle, "/account/invite-claim", body, move |s, r, _| {
            match r {
                Ok(v) if v["error"].as_str().is_none() => {
                    let fp = s.account.as_ref().and_then(|a| a.pairing.as_ref().map(|p| p.fingerprint.clone())).unwrap_or_default();
                    s.qr_note(crate::tf!("app.chooseLetItIn", "fingerprint" => fp));
                }
                Ok(v) => s.qr_note(v["error"].as_str().unwrap_or(crate::t!("that invitation has expired or is already in use")).to_string()),
                Err(e) => s.qr_note(crate::tf!("app.couldntClaimInvitation", "error" => e)),
            }
        });
    }

    /// Checks an entered sign-in code: what device it would sign in, and its fingerprint to compare with the TV's.
    pub fn approve_pair_check(&mut self) {
        if !self.in_account() {
            self.account_note = Some(crate::t!("Sign in first — then you can approve a TV or server with its code.").into());
            return;
        }
        let code: String = self.approve_code_edit.text.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_uppercase();
        if code.len() != 8 {
            self.account_note = Some(crate::t!("That code isn’t 8 characters. Check the other device and try again.").into());
            return;
        }
        let body = serde_json::json!({ "code": code, "key": self.scanned_key(&code) }).to_string();
        net::post_then(&self.handle, "/account/pair-info", body, move |s, r, _| {
            match r {
                Ok(v) if v["error"].as_str().is_none() => {
                    let name = v["name"].as_str().unwrap_or(crate::t!("a device")).to_string();
                    let fingerprint = v["fingerprint"].as_str().unwrap_or("").to_string();
                    s.approve_pending = Some((code.clone(), name, fingerprint));
                    s.account_note = None;
                }
                Ok(v) => { haptics::say(Feel::Refused); s.account_note = Some(v["error"].as_str().unwrap_or(crate::t!("that code has expired or doesn't exist")).to_string()); }
                Err(e) => s.account_note = Some(crate::tf!("app.couldntCheckCode", "error" => e)),
            }
        });
    }

    /// Whether the question about a device that's signing in is on the screen. A film isn't stopped for it.
    pub(crate) fn asking(&self) -> bool { (!self.asks.is_empty() || self.ask_note.is_some()) && self.play.is_none() }

    /// Who is signing in elsewhere, from the account server. A remote starts on the answer that lets nobody in.
    pub(crate) fn show_asks(&mut self, asks: Vec<Ask>, tx: &mut Tx) {
        let new = asks.first().is_some_and(|a| self.asks.first().is_none_or(|b| b.code != a.code));
        self.asks = asks;
        if new && self.asking() && (ui::tv_layout() || tx.focus_visible()) { tx.focus_when_shown("ask-no", true); }
    }

    /// Someone here answered for a device that's signing in: with the number it shows, or None when it isn't theirs.
    pub(crate) fn answer_ask(&mut self, number: Option<String>) {
        if self.asks.is_empty() { return; }
        let ask = self.asks.remove(0);
        let body = serde_json::json!({ "code": ask.code, "number": number.clone().unwrap_or_default() }).to_string();
        net::post_then(&self.handle, "/account/asks", body, move |s: &mut State, r, _| {
            s.ask_note = match r {
                Ok(v) if v["in"] == true => { haptics::say(Feel::Done); s.load_account_devices(); Some(crate::tf!("app.signedInName", "name" => ask.name)) }
                Ok(v) if v["in"] == false => number.map(|_| { haptics::say(Feel::Refused); crate::t!("That wasn’t its number, so it wasn’t let in").to_string() }),
                Ok(v) => v["error"].as_str().map(str::to_string),
                Err(_) => Some(crate::t!("Couldn’t reach your account. Try again on the other device.").into()),
            };
        });
    }

    /// The device's own key from its QR code, where that is how the code got here: core lets in no other.
    fn scanned_key(&self, code: &str) -> String {
        self.approve_scanned.as_ref().filter(|(c, _)| c == code).map(|(_, k)| k.clone()).unwrap_or_default()
    }

    /// Approves the checked device: this phone seals the account key to it (via core), and it signs itself in.
    pub fn approve_pair_confirm(&mut self) {
        // Re-check sign-in at confirm time (the pending check may predate a
        // sign-out): say so plainly instead of letting core's answer read as an
        // expired code. The pending approval is kept, so it can be confirmed
        // again right after signing back in.
        if !self.in_account() {
            self.account_note = Some(crate::t!("Sign in first — then you can approve a TV or server with its code.").into());
            return;
        }
        let Some((code, _, fingerprint)) = self.approve_pending.clone() else { return };
        let body = serde_json::json!({ "code": code, "fingerprint": fingerprint, "key": self.scanned_key(&code) }).to_string();
        net::post_then(&self.handle, "/account/pair-approve", body, move |s, r, _| {
            match r {
                Ok(v) if v["error"].as_str().is_none() => {
                    let name = v["name"].as_str().unwrap_or(crate::t!("that device"));
                    s.approve_pending = None;
                    s.join_showing = None;
                    s.approve_code_edit = TextEdit::new("");
                    s.account_note = Some(crate::tf!("app.signedInNameDone", "name" => name));
                    haptics::say(Feel::Done);
                    s.load_account_devices();
                }
                Ok(v) => { haptics::say(Feel::Refused); s.account_note = Some(v["error"].as_str().unwrap_or(crate::t!("that code has expired or doesn't exist")).to_string()); }
                Err(e) => s.account_note = Some(crate::tf!("app.couldntApprove", "error" => e)),
            }
        });
    }

    fn qr_note(&mut self, msg: String) {
        self.account_note = Some(msg.clone());
        self.sign_in_note = Some(msg);
    }

    /// Starts a camera QR scan (native NDK camera; see qrscan in the android patch set).
    /// `for_server`: the result fills the server-pairing fields; otherwise the account approver.
    /// The camera itself opens from poll() once the permission is granted.
    pub fn start_qr_scan(&mut self, for_server: bool) {
        #[cfg(target_os = "android")]
        {
            crate::android::request_camera_permission();
            self.scanning_qr = true;
            self.qr_for_server = for_server;
            self.qr_started_at = self.clock;
            self.qr_last_frame = 0.0;
            self.qr_camera_since = 0.0;
            self.qr_camera_try = 0.0;
            self.qr_preview = None;
            self.qr_note(crate::t!("Point the camera at the other device’s code…").into());
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = for_server;
            self.qr_note(crate::t!("QR scanning needs the Android app.").into());
        }
    }

    /// Stops an in-flight QR scan and releases the camera.
    pub fn stop_qr_scan(&mut self) {
        self.scanning_qr = false;
        self.qr_preview = None;
        self.qr_camera_since = 0.0;
        self.qr_camera_try = 0.0;
        #[cfg(target_os = "android")]
        rune::android::close_camera();
    }

    /// Routes one scanned text: a pairing link (server+code, or an account sign-in link with its
    /// code) or the bare 8-character code.
    pub fn route_qr_text(&mut self, text: String) {
        let t = text.trim().to_string();
        if t.is_empty() {
            self.qr_note(crate::t!("Scan cancelled.").into());
            return;
        }
        if let Some(code) = invitation(&t) {
            self.join_scan_claim(String::new(), code);
            return;
        }
        if t.starts_with("jasktv://join?") {
            let gp = |key: &str| -> Option<String> {
                let needle = format!("{key}=");
                let i = t.find(&needle)?;
                Some(t[i + needle.len()..].split('&').next()?.to_string())
            };
            if let (Some(server), Some(code)) = (gp("server"), gp("code")) {
                self.join_scan_claim(server, code);
                return;
            }
        }
        let param = |key: &str| -> Option<String> {
            let needle = format!("{key}=");
            let i = t.find(&needle)?;
            Some(t[i + needle.len()..].split('&').next()?.to_string())
        };
        if self.qr_for_server {
            if t.starts_with("jasktv://pair?") {
                if let (Some(server), Some(code)) = (param("server"), param("code")) {
                    self.server_addr_edit = TextEdit::new(&server);
                    self.pair_code_edit = TextEdit::new(&code);
                    self.qr_note(crate::tf!("app.scannedServer", "server" => server));
                    return;
                }
            }
            self.pair_code_edit = TextEdit::new(&t);
            self.qr_note(crate::t!("Code scanned — tap Pair (check the server address above).").into());
        } else {
            let raw = param("c").or_else(|| param("code")).unwrap_or_else(|| t.clone());
            let code: String = raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
            self.approve_code_edit = TextEdit::new(&code);
            self.approve_scanned = t.split_once("&k=").map(|(_, k)| (code.clone(), k.split('&').next().unwrap_or("").to_string()));
            if self.in_account() {
                self.qr_note(crate::t!("Code scanned — checking…").into());
                self.approve_pair_check();
            } else {
                self.qr_note(crate::t!("Sign in first — this code will be checked as soon as you're signed in.").into());
            }
        }
    }

    pub fn save_tmdb_key(&mut self) {
        let key = self.tmdb_key_edit.text.trim().to_string();
        let body = serde_json::json!({ "tmdbKey": &key }).to_string();
        net::post_then(&self.handle, "/api/settings", body, move |s: &mut State, r, tx| {
            match r {
                Ok(_) => {
                    s.prefs.tmdb_key = key.clone();
                    s.save_prefs_checked();
                    s.tmdb_key_edit = TextEdit::new("").secure();
                    s.settings_form = None;
                    s.account_note = Some(if key.is_empty() { crate::t!("TMDB key removed.") } else { crate::t!("TMDB key saved.") }.into());
                    s.load_settings_keys();
                    s.load_home(0, tx.clock()); s.load_home(1, tx.clock());
                }
                Err(e) => s.account_note = Some(crate::tf!("app.couldntSaveKey", "error" => e)),
            }
        });
    }

    /// Saves the OMDB key the same way (core holds it as the omdbKey setting; blank clears it).
    pub fn save_omdb_key(&mut self) {
        let key = self.omdb_key_edit.text.trim().to_string();
        let body = serde_json::json!({ "omdbKey": &key }).to_string();
        net::post_then(&self.handle, "/api/settings", body, move |s: &mut State, r, _| {
            match r {
                Ok(_) => {
                    s.prefs.omdb_key = key.clone();
                    s.save_prefs_checked();
                    s.omdb_key_edit = TextEdit::new("").secure();
                    s.settings_form = None;
                    s.account_note = Some(if key.is_empty() { crate::t!("OMDb key removed.") } else { crate::t!("OMDb key saved.") }.into());
                    s.load_settings_keys();
                }
                Err(e) => s.account_note = Some(crate::tf!("app.couldntSaveKey", "error" => e)),
            }
        });
    }

    /// Points the app at a hand-entered server (or back at the embedded core, with an empty address).
    /// Compatibility entry for the Settings button (`ui.rs` does not pass its `Tx`): stamps
    /// with the last poll clock. The pairing callback uses `set_manual_server_at` with
    /// `Tx::clock()` instead.
    pub fn set_manual_server(&mut self, address: String, secret: String) {
        // Nothing typed isn't "go back to running on its own", which has no secret either and only its own button asks for.
        if address.trim().is_empty() && !secret.trim().is_empty() { self.account_note = Some(crate::t!("Enter the server’s address.").into()); return; }
        self.set_manual_server_at(address, secret, self.clock);
    }

    fn set_manual_server_at(&mut self, address: String, secret: String, clock: f64) {
        self.fence_enrolled_sync(false);
        self.prefs.server_base = address.trim().trim_end_matches('/').to_string();
        self.prefs.server_secret = secret.trim().to_string();
        self.save_prefs_checked();
        net::set_manual(self.prefs.server_base.clone(), self.prefs.server_secret.clone());
        self.mark_welcomed();
        self.reload_all(clock);
    }

    fn reload_all(&mut self, clock: f64) {
        self.ext.reset();
        self.cached_preload_gen = self.cached_preload_gen.wrapping_add(1);
        self.account_epoch = self.account_epoch.wrapping_add(1);
        self.account = None;
        self.account_devices = None;
        self.account_devices_asked += 1;
        self.account_sync_until = 0.0;
        self.account_at = -10.0;
        self.server = ServerState::Checking;
        self.server_due = 0.0;
        invalidate_home_scope(&mut self.home_in_flight, &mut self.homes, &mut self.stale_homes);
        self.library = None;
        self.server_owned = None;
        self.watching = vec![];
        // The library (and with it the watchlist) was just cleared: rebuild the
        // badge lookups now, or watchlisted/downloaded badges keep answering for
        // the old account/source until the fresh loads land.
        self.refresh_title_lookups();
        self.bump_listing_rev();
        self.load_home(0, clock);
        self.load_home(1, clock);
        self.load_owned();
        self.load_library();
        self.load_playlists();
        self.load_settings_keys();
        self.check_account();
    }

    /// Whether the sign-in page is open, with this device's own code on it.
    fn shows_code(&self) -> bool { self.show_sign_in && !self.in_account() }

    /// Asks core whether it's in the account; once it joins, Home loads.
    fn check_account(&mut self) {
        self.account_request = self.account_request.wrapping_add(1);
        let request = self.account_request;
        // Core makes this device's sign-in code only while a page shows it.
        let path = if self.shows_code() { "/health?pair=1" } else { "/health" };
        net::get(&self.handle, path, move |s: &mut State, r: Result<Account, String>, tx| {
            if !account_response_fresh(request, s.account_request) { return; }
            let Ok(a) = r else { return };
            let joined = !s.signed_in() && a.account != "signing_in";
            // The signed-out state before this answer lands, for the staged-code
            // auto-continue below (a code scanned/opened while signed out is
            // checked automatically on the transition into the account).
            let was_in_account = s.in_account();
            let had_account = s.account.is_some();
            let identity_changed = account_identity_changed(
                s.account.as_ref().map(|a| a.account.as_str()), &a.account);
            if s.account.as_ref() != Some(&a) {
                // A scope change between known health states invalidates startup cached
                // views, Home asks and completed Homes. Message/pairing-only updates inside
                // one status are benign and only refresh s.account text. The first /health
                // answer (None -> known) is discovery, not a change — bumping there would
                // cancel the preload in the common fast-health case.
                if identity_changed {
                    s.cached_preload_gen = s.cached_preload_gen.wrapping_add(1);
                    s.account_epoch = s.account_epoch.wrapping_add(1);
                    invalidate_home_scope(&mut s.home_in_flight, &mut s.homes, &mut s.stale_homes);
                }
                s.account = Some(a);
            }
            if was_in_account && !s.in_account() { app_icon::forget(s); }
            // Another account's channels and server. With no account at all both work, so only a change clears them.
            if identity_changed {
                s.server_request += 1;
                (s.server, s.server_due) = (ServerState::Checking, 0.0);
                s.live = Default::default();
            }
            // The transition into the account also covers states `joined` misses
            // (standalone/waiting -> signed_in never passed through `signing_in`,
            // and `signed_in()` is true for standalone): open the catch-up window
            // so the poll re-asks until the account's content has landed, instead
            // of trusting this one load, which can race core's first catch-up.
            let transitioned = sign_in_transition(had_account, was_in_account, s.in_account());
            if identity_changed || joined || transitioned {
                s.fence_enrolled_sync(false);
                if !joined && !transitioned { s.load_settings_keys(); }
            }
            if transitioned { s.account_sync_until = tx.clock() + ACCOUNT_SYNC_SECS; }
            // Asked at once: whether it has a source decides what shows next.
            // Someone is on the page waiting for it. Signed in already as the app opens is nobody's doing.
            if s.show_sign_in && (transitioned || joined && s.in_account()) { haptics::say(Feel::Done); }
            if transitioned || joined && s.in_account() { (s.just_joined, s.syncing.bare, s.syncing_at) = (true, None, -30.0); }
            let replace_homes = homes_to_replace_after_account_change(identity_changed, joined, transitioned);
            if joined {
                s.sign_in_note = None;
                let was_showing = std::mem::replace(&mut s.show_sign_in, false);
                s.load_home(0, tx.clock()); s.load_home(1, tx.clock()); s.load_library(); s.load_owned(); s.load_playlists(); s.load_settings_keys();
                // Joining (e.g. phone approval) unmounts the sign-in page: focus dest nav,
                // not the dead field. A welcome that becomes shown instead keeps its
                // UI autofocus first choice (`welcome-signin`, tv_first).
                if was_showing && (ui::tv_layout() || tx.focus_visible()) {
                    let key = Self::dest_nav_key(s.dest);
                    tx.focus_when_shown(key, true);
                }
            } else if transitioned {
                s.load_home(0, tx.clock()); s.load_home(1, tx.clock()); s.load_library(); s.load_owned(); s.load_playlists(); s.load_settings_keys();
            } else {
                // Known identity change: completed Homes and old-scope in-flight asks were
                // invalidated above, so re-ask both unless joined/transitioned already did.
                for (i, replace) in replace_homes.into_iter().enumerate() {
                    if replace { s.load_home(i, tx.clock()); }
                }
            }
            // A code staged while signed out (scan or open link, held in
            // `approve_code_edit`) continues on its own now that this device is
            // in the account — no extra tap on Continue. `approve_pair_check`
            // re-checks sign-in and the 8-character code, and reports a stale
            // code as expired, just as the manual tap would.
            let auto_approve = auto_approve_staged(was_in_account, s.in_account(), &s.approve_code_edit.text, s.approve_pending.is_some());
            if auto_approve { s.approve_pair_check(); }
            if s.dest == Dest::Settings && s.in_account() && !was_in_account { s.approve_code_edit = TextEdit::new(""); s.account_note = None; }
            // At the start too: whether it has Premium is shown on every page.
            if s.in_account() && !was_in_account { s.load_account_devices(); }
            if joined || s.server_due == 0.0 { s.check_servers(); }
            if s.pending_open_url.is_some() { s.consume_pending_open_url(tx); }
        });
    }

    fn check_servers(&mut self) {
        // One request at a time, independently of Home and the background animation.
        self.server_due = f64::INFINITY;
        self.server_request += 1;
        let request = self.server_request;
        net::get(&self.handle, "/api/servers", move |s, r: Result<Vec<ServerStatus>, String>, tx| {
            if request != s.server_request { return; }
            s.server = match r {
                Ok(mut rows) => match rows.iter().position(|r| r.reachable) {
                    Some(i) => ServerState::Connected(rows.swap_remove(i)),
                    None => rows.into_iter().find(|r| r.refused.is_some()).map_or(ServerState::Offline, |r| ServerState::Refused(r.name)),
                },
                Err(_) => match net::refused() { Some(r) => ServerState::Refused(r.server), None => ServerState::Unavailable },
            };
            if matches!(&s.server, ServerState::Connected(_)) && (s.dest == Dest::Library || (0..2).any(|i| s.server_media_pending(i))) {
                s.load_owned();
                s.load_library();
            }
            // A device being set up hears of its server at any moment.
            s.server_due = tx.clock() + if s.syncing.settling && !matches!(&s.server, ServerState::Connected(_)) { 2.0 }
                // A device that plays from a server notices at once when there's one, as after the PC was started.
                else if !matches!(&s.server, ServerState::Connected(_)) && !s.keeps_library() && s.signed_in() { 4.0 } else { 30.0 };
            tx.wake_at_key(rune::WakeKey::new(0x53525652), s.server_due);
        });
    }

    /// Whether home `i`'s Discovery hero is actually on screen: its destination is
    /// current and no full-screen route (player, title/person, search, personal
    /// collection, welcome/sign-in) covers it. Cached/live Home warming uses this so an
    /// overlay's leftover destination does not classify a hidden hero as foreground.
    fn home_hero_on_screen(&self, i: usize) -> bool {
        self.dest.home() == Some(i)
            && self.play.is_none()
            && self.open.is_empty()
            && self.personal_collection.is_none()
            && !self.show_sign_in
            && !self.welcome_shown()
            && self.search_closed()
    }

    fn load_home(&mut self, i: usize, clock: f64) {
        self.home_requests[i] += 1;
        let request = self.home_requests[i];
        let epoch = self.account_epoch;
        self.home_in_flight[i] = Some(HomeAsk { request, epoch, expires_at: clock + HOME_REQUEST_LEASE_SECS });
        let kind = if i == 1 { "shows" } else { "movies" };
        net::get(&self.handle, &format!("/api/home/{kind}?compact=1"), move |s: &mut State, r: Result<Home, String>, _| {
            // Clear on success or error, but never clear a newer request's token.
            finish_home_request(&mut s.home_in_flight[i], request, epoch);
            // §9.2 ordering guard: drop answers superseded by a newer ask for this
            // Home, or asked under a previous account/server scope — including their
            // `stale_homes` write below, which an older cached answer used to flip
            // back on over a newer live one. (The disk preload is not a Home ask and
            // is unaffected: it only ever fills an empty slot under its own generation.)
            if !home_response_fresh(request, s.home_requests[i], epoch, s.account_epoch) { return; }
            match r {
            Ok(h) => {
                s.stale_homes[i] = h.cached;
                if s.homes[i].as_ref() != Some(&h) {
                    let ahead = !s.home_hero_on_screen(i);
                    // On Android/TV don't warm an off-screen home's featured/shelf art at
                    // all: those decodes only competed with the screen actually showing.
                    // The current home still warms (its hero/shelf are the visible art).
                    if !ahead || !(cfg!(target_os = "android") || ui::tv_layout()) {
                        if let Some(card) = h.featured.first() { s.warm_discovery_hero(card, ahead); }
                        if let Some(shelf) = h.shelves.first() { s.warm_shelf(shelf); }
                    }
                    s.homes[i] = Some(h);
                    s.bump_listing_rev();
                }
            }
            Err(e) => eprintln!("home: {e}"),
            }
        });
    }

    /// The Library response carries the media-server catalogue independently of Home. On
    /// startup it often arrives later than the IPTV shelves, so never freeze the server view
    /// at the earlier Home snapshot.
    /// Whether any media-server catalogue is available (for greying the Media server destination).
    pub fn library_available(&self) -> bool {
        !self.owned_cards(0).is_empty() || !self.owned_cards(1).is_empty()
    }

    /// Lets the account's other devices use this computer as their server, or no longer.
    #[cfg(all(not(any(target_arch = "wasm32", target_os = "android")), any(windows, target_os = "macos", feature = "mpv", test)))]
    pub fn set_sharing(&mut self, on: bool) { self.set_sharing_with(on, net::share_override()); }

    #[cfg(all(not(any(target_arch = "wasm32", target_os = "android")), any(windows, target_os = "macos", feature = "mpv", test)))]
    pub(crate) fn set_sharing_with(&mut self, on: bool, forced: Option<bool>) {
        self.prefs.share = on;
        self.save_prefs_checked();
        net::apply_share(on, forced);
        #[cfg(windows)]
        crate::tray::chose(&self.prefs);
    }

    #[cfg(windows)]
    pub fn set_with_windows(&mut self, on: bool) {
        self.prefs.with_windows = on;
        self.save_prefs_checked();
        crate::tray::start_with_windows(on, true);
        crate::tray::chose(&self.prefs);
    }

    /// Whether this app has folders of its own to play from: on a computer, unless it was pointed at another server.
    pub fn keeps_library(&self) -> bool {
        #[cfg(engine)]
        { !cfg!(target_os = "android") && net::embedded() && self.prefs.server_base.is_empty() }
        #[cfg(not(engine))]
        false
    }

    pub fn owned_cards(&self, i: usize) -> &[Card] {
        if let Some(cards) = &self.server_owned { return cards; }
        if let Some(lib) = &self.library {
            if lib.owned.iter().any(|c| c.show == (i == 1)) { return &lib.owned; }
        }
        self.homes[i].as_ref().map_or(&[], |h| h.owned.as_slice())
    }

    pub fn server_media_pending(&self, i: usize) -> bool {
        let have = self.owned_cards(i).iter().filter(|c| c.show == (i == 1)).count() as u64;
        match &self.server {
            ServerState::Checking => have == 0,
            ServerState::Connected(server) => server.library.is_some_and(|(films, shows)| have < if i == 1 { shows } else { films }),
            _ => false,
        }
    }

    /// The (destination, scope) slot for sort/genre/scroll state: movies 0-2, shows 3-5, library 6.
    pub fn filter_slot(&self) -> usize {
        match self.dest.home_index() {
            Some(i) => i * 3 + self.scope[i] as usize,
            None => 6,
        }
    }

    pub fn scroll_slot(&self) -> usize { if self.dest == Dest::Home { 7 } else { self.filter_slot() } }

    pub fn cur_sort(&self) -> u8 { self.sorts[self.filter_slot()] }

    pub fn cur_genres(&self) -> &[String] { &self.genres[self.filter_slot()] }

    pub fn load_owned(&mut self) {
        self.owned_request += 1;
        let request = self.owned_request;
        net::get(&self.handle, "/api/owned", move |s: &mut State, result: Result<Vec<Card>, String>, _| {
            if s.owned_request == request {
                if let Ok(cards) = result { s.owned_came(cards); }
            }
        });
    }

    pub fn load_matching(&mut self) {
        net::get(&self.handle, "/api/matching", |s: &mut State, r: Result<model::MatchingSummary, String>, _| {
            s.matching = r.ok();
        });
    }

    pub fn source_height(&self) -> u32 {
        match self.prefs.source_height {
            1 => 0,
            0 => {
                #[cfg(target_os = "android")]
                { crate::android::display_lines().unwrap_or(1080) }
                #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
                {
                    let displays = rune::displays();
                    displays.iter().find(|d| d.primary).or_else(|| displays.first())
                        .map(|d| d.size.0.min(d.size.1) as u32).unwrap_or(1080)
                }
                #[cfg(target_arch = "wasm32")]
                { web_sys::window().and_then(|w| w.screen().ok()).and_then(|s| Some(s.width().ok()?.min(s.height().ok()?) as u32)).unwrap_or(1080) }
            }
            height => height,
        }
    }

    fn source_query(&self) -> String {
        format!("maxHeight={}&language={}", self.source_height(), if self.prefs.audio_language == 2 { "any" } else { "en" })
    }

    pub fn set_source_height(&mut self, height: u32, tx: &mut Tx) {
        self.set_prefs(|p| p.source_height = height, tx);
        self.refresh_continuation();
    }

    /// Paint the saved first views from the embedded core's cache while HTTP/core startup
    /// finishes — asynchronously: setup returns at once (the shell is interactive) and one
    /// worker thread reads+parses in route order — the current route's compact home first
    /// (the startup Home route has none, so its library leads), then personal content,
    /// then the other home — posting each result back under the generation captured here.
    /// Route/account changes bump `cached_preload_gen`, and an apply also requires its slot
    /// still empty, so a late disk result can never overwrite live data or another
    /// route's/account's state; the fresh loads setup/poll already fired replace (or
    /// pre-empt) the cached paint. Core's `cached_view` keeps its signed-out watch-state
    /// stripping on this path (the read still goes through it, now off the UI thread).
    fn preload_cached_views(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.prefs.server_base.is_empty() {
            let preload_gen = self.cached_preload_gen;
            let handle = self.handle.clone();
            let max_h = self.source_height().to_string();
            let lang = if self.prefs.audio_language == 2 { "any" } else { "en" };
            let library_key = jasktv_core::view_key(&["library"], &[("maxHeight", &max_h), ("language", lang)]);
            // Spawn in `preload_order` (current route first) but read/parse the saved library and
            // both compact homes in parallel: the startup Home needs the library first paint, while
            // a serial reader made the homes wait behind the library JSON parse before a Movies/
            // Shows tap could paint cached content. Each slot still applies under its own generation
            // and only into an empty slot, so live data/preload freshness rules are unchanged.
            let order = preload_order(self.dest.home());
            let mut spawn_failed = false;
            for slot in order {
                let handle = handle.clone();
                let library_key = library_key.clone();
                let spawned = std::thread::Builder::new().name("jasktv-preload".into()).spawn(move || {
                    match slot {
                        Some(i) => {
                            let key = if i == 1 { "home/shows?compact=1" } else { "home/movies?compact=1" };
                            let t0 = rune::time::Instant::now();
                            if let Some(mut h) = crate::net::cached_view(key).and_then(|t| serde_json::from_str::<Home>(&t).ok()) {
                                h.cached = true;
                                let cards = h.all.len();
                                handle.update(move |s: &mut State, tx| {
                                    if s.cached_preload_gen != preload_gen || s.homes[i].is_some() { return; }
                                    s.stale_homes[i] = true;
                                    // Warm the cached hero + first shelf now so the first paint after
                                    // visiting Movies/Shows has art in flight; phone warms off-route
                                    // cached homes too (TV/Android keep the off-screen warm guard).
                                    // An off-screen home (another destination, or one covered by an
                                    // open player/title/search/collection/sign-in) is only
                                    // speculation: keep its hero out of the foreground image queue so
                                    // the screen actually showing is not queued behind it, and do not
                                    // request an immediate extra frame for a view nobody sees (Rune
                                    // still commits the state on the normal next frame).
                                    let on_screen = s.home_hero_on_screen(i);
                                    let ahead = !on_screen;
                                    if on_screen || ui::phone_layout() || !(cfg!(target_os = "android") || ui::tv_layout()) {
                                        if let Some(card) = h.featured.first() { s.warm_discovery_hero(card, ahead); }
                                        if let Some(shelf) = h.shelves.first() { s.warm_shelf(shelf); }
                                    }
                                    s.homes[i] = Some(h);
                                    s.bump_listing_rev();
                                    if on_screen { tx.instant(); }
                                });
                                eprintln!("jasktv: preload {key} in {} ms ({cards} cards)", t0.elapsed().as_millis());
                            }
                        }
                        None => {
                            let t0 = rune::time::Instant::now();
                            if let Some(mut lib) = crate::net::cached_view(&library_key).and_then(|t| serde_json::from_str::<Library>(&t).ok()) {
                                lib.cached = true;
                                startup::mark("app.home.read");
                                handle.update(move |s: &mut State, tx| {
                                    if s.cached_preload_gen != preload_gen || s.library.is_some() { return; }
                                    s.stale_library = true;
                                    s.library_came(lib);
                                    let mut resumed = false;
                                    if let Some((item, paused)) = s.resume_on_start.take() {
                                        if s.play.is_none() {
                                            resumed = true;
                                            let queue = item.next.clone();
                                            s.play(item, queue);
                                            #[cfg(engine)]
                                            if let Some(p) = &mut s.play { p.pause_after_recovery = paused; }
                                            #[cfg(not(engine))]
                                            let _ = paused;
                                        }
                                    }
                                    if !resumed { tx.instant(); }
                                });
                                eprintln!("jasktv: preload library in {} ms", t0.elapsed().as_millis());
                            }
                        }
                    }
                });
                if spawned.is_err() { spawn_failed = true; }
            }
            if spawn_failed { eprintln!("jasktv: preload thread spawn failed; cached views skipped"); }
        }
    }

    /// Takes what core's `glance` says when it changed.
    pub(crate) fn pc_came(&mut self, g: Option<serde_json::Value>) -> bool {
        if self.pc == g { return false; }
        self.pc = g;
        true
    }

    /// Core's `glance` each few seconds on a Mac or Linux computer: streaming, sharing and the server line. Windows'
    /// tray already reads it every few seconds on its own thread, so the poll does not there.
    #[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
    fn follow_pc(&mut self, now: f64, tx: &mut Tx) -> bool {
        const EVERY: f64 = 5.0;
        // Core's glance parses the media library under its lock; a first picture must not wait for that.
        if !crate::startup::glance_ready(false) {
            tx.wake_after(std::time::Duration::from_millis(100));
            return false;
        }
        if now < self.pc_at + EVERY {
            tx.wake_after(std::time::Duration::from_secs_f64((self.pc_at + EVERY - now).max(0.05)));
            return false;
        }
        self.pc_at = now;
        tx.wake_after(std::time::Duration::from_secs_f64(EVERY));
        pc_glance(self.handle.clone());
        false
    }
    /// What's going on in the background. Asked often only while something is.
    fn load_syncing(&mut self, now: f64) {
        self.syncing_at = now;
        self.syncing_asked = true;
        net::get(&self.handle, "/api/syncing", |s: &mut State, r: Result<Syncing, String>, tx| {
            s.syncing_asked = false;
            let Ok(new) = r else { return };
            if s.syncing == new { return; }
            // The device has its library now: its own answers instead of the ones it was lent.
            let settled = s.syncing.settling && !new.settling;
            s.syncing = new;
            if s.syncing.bare == Some(false) { s.just_joined = false; }
            if s.wants_source() { tx.focus_when_shown("welcome-playlist", true); }
            if settled {
                s.load_home(0, tx.clock());
                s.load_home(1, tx.clock());
                s.load_library();
                s.load_owned();
            }
        });
    }

    /// The Library, saved or live, in place of the one there was.
    fn library_came(&mut self, lib: Library) {
        let saved = lib.cached;
        // The live answer usually repeats the saved one already painted: nothing a listing reads
        // changed, so keep the painted cards and only run the non-listing side effects.
        if self.watching == lib.watching
            && self.library.as_ref().is_some_and(|old| old.watching == lib.watching
                && old.owned == lib.owned && old.watchlist == lib.watchlist) {
            if let Some(old) = &mut self.library { old.cached = saved; }
            app_icon::tell(self);
            if !saved { self.show_jump_list(); }
            return;
        }
        self.watching = lib.watching.clone();
        self.library = Some(lib);
        app_icon::tell(self);
        // A saved one is about to be followed by what is so, and the start has enough to do.
        if !saved { self.show_jump_list(); }
        self.refresh_title_lookups();
        self.bump_listing_rev();
    }

    fn owned_came(&mut self, cards: Vec<Card>) {
        self.server_owned = Some(cards);
        self.bump_listing_rev();
    }

    pub fn load_library(&mut self) {
        self.library_request += 1;
        let request = self.library_request;
        self.load_downloads();
        self.load_profiles();
        self.load_reminders();
        self.load_known_scores();
        self.load_free();
        net::get(&self.handle, &format!("/api/library?{}", self.source_query()), move |s: &mut State, r: Result<Library, String>, _| {
            if s.library_request != request { return; }
            if let Ok(l) = r {
                s.stale_library = l.cached;
                s.library_came(l);
                if let Some((item, paused)) = s.resume_on_start.take() {
                    if s.play.is_none() {
                        let queue = item.next.clone();
                        s.play(item, queue);
                        #[cfg(engine)]
                        if let Some(p) = &mut s.play { p.pause_after_recovery = paused; }
                        #[cfg(not(engine))]
                        let _ = paused;
                    }
                }
            }
        });
    }

    /// Whose download it is, for core to say so when it has ended.
    fn asked_by(&self) -> serde_json::Value { serde_json::json!(self.profile().map(|p| &p.id)) }

    /// Toggle the reusable downloads popover and refresh its live list when opening.
    pub fn toggle_downloads(&mut self) {
        let open = !self.downloads_open;
        self.close_downloads();
        self.downloads_open = open;
        if open { self.load_downloads(); }
        // An open popover counts as engaged for the TV bar dim (see `sync_header_opacity`).
        self.sync_desktop_header();
    }

    /// Refreshes core's saved copies (/api/downloads): the Library downloads area, the sidebar
    /// indicator/popover and the Sources sheet's per-copy state all read these.
    pub fn load_downloads(&mut self) {
        if self.dl.made_up { return; }
        self.downloads_at = self.clock;
        self.downloads_request += 1;
        let request = self.downloads_request;
        net::get(&self.handle, "/api/downloads", move |s: &mut State, r: Result<AllDownloads, String>, tx| {
            // Stale: a newer ask superseded this one (poll, Library, a retry); applying it would
            // resurrect an older list and sample a speed that no longer holds.
            if s.downloads_request != request { return; }
            if let Ok(d) = r {
                // Nothing new: nothing is drawn again for it.
                if !s.downloads_came(d) { s.note_downloads_refreshed(tx); tx.live_only(); return; }
                s.refresh_title_lookups();
                // Drop a stale Downloaded-only episodes filter once this title has no finished
                // copies left, so it cannot silently re-apply when a new download completes later.
                let items = &s.downloads;
                let still_done = |o: &Open| o.card.tmdb.is_some_and(|t| items.iter().any(|x|
                    x.state == "done" && x.tmdb == Some(t) && (x.kind == "episode") == o.card.show));
                for o in s.open.iter_mut() {
                    if o.downloaded_only && !still_done(o) { o.downloaded_only = false; }
                }
                for (_, o) in s.titles.iter_mut() {
                    if o.downloaded_only && !still_done(o) { o.downloaded_only = false; }
                }
                s.note_downloads_refreshed(tx);
            }
        });
    }

    /// A fresh /api/downloads list just landed: sample its aggregate speed for the sidebar bars (one
    /// sample per refresh, taken from the list just applied), drop the bars when nothing is
    /// running or queued, and keep the poll coming every second while something is — so a
    /// download started or retried anywhere resumes the 1 s refresh as soon as it is seen,
    /// without the poll having to notice first. Failed/done lists keep no wake.
    fn note_downloads_refreshed(&mut self, tx: &mut Tx) {
        if let Some(every) = ui::downloads::pace(&self.downloads) {
            let speed: u64 = self.downloads.iter().filter(|d| d.state == "running").map(|d| d.speed).sum();
            self.download_hist.push(speed as f32 / 1_000_000.0);
            if self.download_hist.len() > 30 {
                let drop = self.download_hist.len() - 30;
                self.download_hist.drain(..drop);
            }
            tx.wake_after(std::time::Duration::from_secs_f64(every));
        } else {
            self.download_hist.clear();
        }
    }

    /// Rebuilds the badge lookup sets from the current `downloads` and
    /// `library.watchlist`. Called at their only replacement sites (`load_downloads`,
    /// `load_library`, the cached-library preload, the watchlist toggle callback and
    /// `reload_all`, which clears the library); the selectors below then never scan
    /// either list per card.
    fn refresh_title_lookups(&mut self) {
        let watchlist: &[Card] = match &self.library { Some(lib) => &lib.watchlist, None => &[] };
        let lookups = build_title_lookups(&self.downloads, watchlist);
        self.title_lookups = lookups;
    }

    /// A downloaded (done) copy of this episode in core's library, if any.
    pub fn downloaded_episode(&self, tmdb: Option<i64>, season: i64, episode: i64) -> bool {
        tmdb.is_some_and(|t| self.title_lookups.downloaded_episodes.contains(&(t, season, episode)))
    }

    /// This episode is queued or running in core's library, if any.
    pub fn downloading_episode(&self, tmdb: Option<i64>, season: i64, episode: i64) -> bool {
        tmdb.is_some_and(|t| self.title_lookups.downloading_episodes.contains(&(t, season, episode)))
    }

    /// Any finished download of this title (a film, or any episode of a show).
    pub fn downloaded_title(&self, show: bool, tmdb: Option<i64>) -> bool {
        tmdb.is_some_and(|t| self.title_lookups.downloaded_titles.contains(&(show, t)))
    }

    /// Any in-flight download of this title.
    pub fn downloading_title(&self, show: bool, tmdb: Option<i64>) -> bool {
        tmdb.is_some_and(|t| self.title_lookups.downloading_titles.contains(&(show, t)))
    }

    pub fn any_downloaded(&self) -> bool { self.title_lookups.any_done }

    pub fn watchlisted(&self, card: &Card) -> bool {
        card.tmdb.is_some_and(|t| self.title_lookups.watchlist.contains(&(card.show, t)))
    }

    /// A listing source was replaced: every cached listing keyed on the old revision now
    /// misses. Called at each replacement site (`library` incl. its watchlist,
    /// `server_owned`, `homes`, `results`, `watching`); the source pointer/length in each
    /// key is the second guard. Downloads deliberately do not bump: badges read the live
    /// `title_lookups`, never the cached cards, so a download landing needs no relisting.
    fn bump_listing_rev(&mut self) {
        self.listing_rev = self.listing_rev.wrapping_add(1);
    }

    /// The cached listing for `key`, building it (once) through `build` on a miss.
    /// The cache borrow is held across `build`, so `build` must not re-enter
    /// `listing` (or borrow `listing_cache`) — every caller passes a pure
    /// `compute_*` pass over a captured source slice, and the two sequential
    /// listings in `library_listing` are safe because each call returns (and
    /// drops the borrow) before the next begins.
    fn listing(&self, key: ListingKey, build: impl FnOnce() -> ListingPayload) -> ListingEntry {
        {
            let mut cache = self.listing_cache.borrow_mut();
            if let Some(hit) = cache.get(&key) { return hit; }
            let payload = build();
            let entry = ListingEntry {
                key,
                cards: payload.cards,
                idx: payload.idx,
                genre_counts: payload.genre_counts,
                lib_counts: payload.lib_counts,
            };
            cache.insert(entry.clone());
            entry
        }
    }

    /// The `(source, type filter, toggle slot)` the filterable pass reads, selected exactly
    /// as the old `filterable_refs` did: a home's "your server" scope reads that home's
    /// owned cards forced to its type, everything else reads the Library's owned list
    /// under the Library type chip.
    fn filterable_source(&self) -> (&[Card], u8, usize) {
        match self.dest.home_index() {
            Some(i) if self.scope[i] == 1 => (self.owned_cards(i), if i == 1 { 2 } else { 1 }, self.filter_slot()),
            _ => (self.library.as_ref().map_or(&[], |l| l.owned.as_slice()), self.lib_type, self.filter_slot()),
        }
    }

    /// The genre dropdown's data: the filterable total ("All genres" count) and the
    /// per-genre counts, from the cached filterable pass (rebuilt only when the source,
    /// type chip or toggles change — never for a genre reselection, which is pre-count).
    pub(crate) fn genre_menu(&self) -> (usize, std::rc::Rc<[(String, usize)]>) {
        let (source, type_filter, slot) = self.filterable_source();
        let (show_anime, show_nsfw) = (self.anime[slot], self.nsfw[slot]);
        // The Library's own filter: a home's "On your server" has no such switch.
        let unwatched = self.unwatched && slot == 6;
        let key = ListingKey {
            rev: self.listing_rev,
            src: (source.as_ptr() as usize, source.len()),
            kind: LIST_FILTERABLE,
            a: type_filter, b: u8::from(unwatched), c: 0,
            show_anime, show_nsfw,
            match_all: false,
            genres: Vec::new(),
        };
        let entry = self.listing(key, || {
            let d = compute_filterable(source, type_filter, show_anime, show_nsfw, unwatched);
            ListingPayload {
                cards: Vec::new().into(),
                idx: d.idx.into(),
                genre_counts: d.genre_counts.into(),
                lib_counts: d.lib_counts,
            }
        });
        (entry.idx.len(), entry.genre_counts)
    }

    /// The Library page's listing: chip counts `[all, movies, shows, anime, nsfw, unwatched]` and the
    /// filtered + genre-filtered + sorted cards, both from the cached passes over the
    /// Library's owned list under slot 6's toggles/genres/sort. The returned `Rc` is the
    /// cached payload itself — no per-rebuild clone of the catalogue.
    pub(crate) fn library_listing(&self) -> ([usize; 6], std::rc::Rc<[Card]>) {
        let source: &[Card] = self.library.as_ref().map_or(&[], |l| l.owned.as_slice());
        let slot = 6usize;
        let (type_filter, show_anime, show_nsfw, sort, match_all) =
            (self.lib_type, self.anime[slot], self.nsfw[slot], self.sorts[slot], self.prefs.genre_match_all);
        let unwatched = self.unwatched;
        let rev = self.listing_rev;
        let src = (source.as_ptr() as usize, source.len());
        let fkey = ListingKey {
            rev, src, kind: LIST_FILTERABLE, a: type_filter, b: u8::from(unwatched), c: 0,
            show_anime, show_nsfw, match_all: false, genres: Vec::new(),
        };
        let filterable = self.listing(fkey, || {
            let d = compute_filterable(source, type_filter, show_anime, show_nsfw, unwatched);
            ListingPayload {
                cards: Vec::new().into(),
                idx: d.idx.into(),
                genre_counts: d.genre_counts.into(),
                lib_counts: d.lib_counts,
            }
        });
        let genres = self.genres[slot].clone();
        let skey = ListingKey {
            rev, src, kind: LIST_SORTED, a: type_filter, b: u8::from(unwatched), c: sort,
            show_anime, show_nsfw, match_all, genres: genres.clone(),
        };
        let idx = filterable.idx.clone();
        let sorted = self.listing(skey, || {
            let sorted_idx = compute_sorted_owned(source, &idx, &genres, match_all, sort);
            ListingPayload::cards(sorted_idx.iter().map(|&i| source[i as usize].clone()).collect())
        });
        (filterable.lib_counts, sorted.cards)
    }

    /// What you're in the middle of, among the likeliest of the titles found: it is shown as what it is, with where you are,
    /// and goes on from there.
    pub(crate) fn search_going(&self) -> Vec<&Watching> {
        /// Further down, it isn't what was looked for.
        const LIKELY: usize = 12;
        if self.search_type != ui::FIND_ALL || self.search_scope != 0 { return Vec::new(); }
        let likely = self.results.iter().flatten().take(LIKELY);
        likely.filter_map(|c| self.watching.iter().find(|w| w.card.show == c.show && (w.card.key == c.key || c.tmdb.is_some() && w.card.tmdb == c.tmdb))).collect()
    }

    /// The search page's filtered titles (scope/type chips), cached per results revision and chip selection: the first
    /// `n`, or with `rest` those after them. Result order is preserved.
    pub(crate) fn search_listing(&self, n: usize, rest: bool) -> std::rc::Rc<[Card]> { self.search_listing_in(self.search_scope, self.search_type, n, rest) }

    /// The same for a `scope` (0 everything, 1 what is owned, 2 what isn't) and kind of its own.
    pub(crate) fn search_listing_in(&self, scope: u8, ty: u8, n: usize, rest: bool) -> std::rc::Rc<[Card]> {
        let source: &[Card] = self.results.as_deref().unwrap_or(&[]);
        let key = ListingKey {
            rev: self.listing_rev,
            src: (source.as_ptr() as usize, source.len()),
            kind: LIST_SEARCH, a: scope + if self.search_going().is_empty() { 0 } else { 10 }, b: ty, c: n.min(127) as u8 * 2 + u8::from(rest),
            show_anime: false, show_nsfw: false, match_all: false, genres: Vec::new(),
        };
        self.listing(key, || {
            let mut idx = compute_search(source, scope, ty);
            // Those have a card of their own over these.
            let going: Vec<(bool, Option<i64>, &str)> = self.search_going().iter().map(|w| (w.card.show, w.card.tmdb, w.card.key.as_str())).collect();
            if !going.is_empty() { idx.retain(|&i| { let c = &source[i as usize]; !going.iter().any(|(show, tmdb, key)| *show == c.show && (*key == c.key || c.tmdb.is_some() && *tmdb == c.tmdb)) }); }
            let (skip, take) = if rest { (n, usize::MAX) } else { (0, n) };
            ListingPayload::cards(idx.iter().skip(skip).take(take).map(|&i| source[i as usize].clone()).collect())
        }).cards
    }

    /// The personal Watchlist collection's cards (kind chip + sort chip), cached.
    pub(crate) fn watchlist_listing(&self) -> std::rc::Rc<[Card]> {
        let source: &[Card] = self.library.as_ref().map_or(&[], |l| l.watchlist.as_slice());
        let (kind, sort) = (self.personal_kind, self.personal_sort);
        let key = ListingKey {
            rev: self.listing_rev,
            src: (source.as_ptr() as usize, source.len()),
            kind: LIST_WATCHLIST, a: kind, b: sort, c: 0,
            show_anime: false, show_nsfw: false, match_all: false, genres: Vec::new(),
        };
        self.listing(key, || {
            let idx = compute_watchlist(source, kind, sort);
            ListingPayload::cards(idx.iter().map(|&i| source[i as usize].clone()).collect())
        }).cards
    }

    /// The personal Continue-watching collection's indexes into `watching` (kind chip +
    /// sort chip), cached. The items themselves stay in `State::watching` (badges and
    /// progress read live), so only the ordering is cached.
    pub(crate) fn watching_indexes(&self) -> std::rc::Rc<[u32]> {
        let source: &[Watching] = &self.watching;
        let (kind, sort) = (self.personal_kind, self.personal_sort);
        let key = ListingKey {
            rev: self.listing_rev,
            src: (source.as_ptr() as usize, source.len()),
            kind: LIST_WATCHING, a: kind, b: sort, c: 0,
            show_anime: false, show_nsfw: false, match_all: false, genres: Vec::new(),
        };
        self.listing(key, || ListingPayload::indexes(compute_watching(source, kind, sort))).idx
    }

    pub fn toggle_watchlist(&mut self, card: Card) {
        if self.watchlist_pending || self.library.is_none() { return; }
        let Some(id) = card.tmdb else { return };
        let saved = !self.watchlisted(&card);
        self.watchlist_pending = true;
        haptics::switched(saved);
        self.watchlist_note = None;
        net::post_then(&self.handle, "/api/watchlist", serde_json::json!({"tmdb": id, "show": card.show, "saved": saved}).to_string(),
            |s, result, _| {
                s.watchlist_pending = false;
                match result.and_then(|v| serde_json::from_value::<Vec<Card>>(v["watchlist"].clone()).map_err(|e| e.to_string())) {
                    Ok(cards) => {
                        s.library_request += 1;
                        if let Some(lib) = &mut s.library { lib.watchlist = cards; }
                        s.refresh_title_lookups();
                        s.bump_listing_rev();
                    }
                    Err(e) => { eprintln!("watchlist: {e}"); s.watchlist_note = Some(crate::t!("Couldn't update Watchlist. Try again.").into()); haptics::say(Feel::Refused); }
                }
            });
    }

    pub fn remove_watching(&mut self, item: Watching) {
        if self.removing_watching || item.identity.is_empty() { return; }
        self.removing_watching = true;
        self.watching_note = None;
        net::post_then(&self.handle, "/api/watching/remove", serde_json::json!({
            "identity": item.identity, "updated_at": item.updated_at
        }).to_string(), |s, result, _| {
            s.removing_watching = false;
            match result.and_then(|v| serde_json::from_value::<Vec<Watching>>(v["watching"].clone()).map_err(|e| e.to_string())) {
                Ok(rows) => {
                    s.library_request += 1;
                    s.watching = rows.clone();
                    if let Some(lib) = &mut s.library { lib.watching = rows; }
                    app_icon::tell(s);
                    s.bump_listing_rev();
                    s.show_jump_list();
                }
                Err(e) => {
                    eprintln!("continue watching: {e}");
                    s.watching_note = Some(crate::t!("Couldn't remove title. Try again.").into());
                }
            }
        });
    }

    /// Core says it of the copies there are; every page that shows how far you are is then asked for again.
    pub fn mark_watched(&mut self, mark: &Mark) {
        if self.marking { return; }
        self.marking = true;
        haptics::switched(mark.on);
        self.watchlist_note = None;
        let body = serde_json::json!({ "show": mark.card.show, "tmdb": mark.card.tmdb, "key": mark.card.key,
            "season": mark.season, "episode": mark.episode, "watched": mark.on }).to_string();
        net::post_then(&self.handle, "/api/watched", body, |s, result, tx| {
            s.marking = false;
            if let Err(e) = result {
                eprintln!("mark watched: {e}");
                s.watchlist_note = Some(crate::t!("Couldn’t change what’s watched. Try again.").into());
                haptics::say(Feel::Refused);
                return;
            }
            s.refresh_continuation();
            for i in 0..2 { if s.homes[i].is_some() { s.load_home(i, tx.clock()); } }
        });
    }

    /// Something visible changed: the background drifts for a few seconds, then comes to rest.
    pub fn stir(&mut self, tx: &mut Tx) {
        // Already armed well ahead: poll's moving-waves loop self-wakes (~33 ms) while the
        // waves move, so a fresh 16 ms wake per key/focus event is pure churn. And only
        // Discovery pages (Movies/Shows) can show the waves at all — on Settings, Library,
        // Live, title and search pages the wake only ran poll (image-retry scan, device
        // poll, timers) on every keypress for no visual change. Route changes to a
        // Discovery page still arm via poll's becoming-visible window (and its 1 s recheck
        // there), and `waves_until` is always extended so a window opened within 8 s moves.
        // Background Off (including the TV/arm32 default until the user chooses one): no
        // window to arm and no wake to schedule — stirring is waves-only, so return here.
        if self.waves_mode() == "off" { return; }
        let already_armed = self.waves_until > self.clock + 1.0;
        if ui::tv_layout() {
            // TV: a keypress every few seconds must not keep the waves (and their
            // full-screen redraws) alive indefinitely. Arm a shorter window, and only
            // re-arm once the current one is nearly spent; navigation itself stays
            // responsive because no timer is running behind it.
            if self.waves_until < self.clock + 1.5 { self.waves_until = self.clock + 4.0; }
        } else {
            self.waves_until = self.clock + 8.0;
        }
        if !already_armed && self.dest.home_index().is_some() && !self.prefs.reduce_motion && self.waves_mode() == "live" {
            tx.wake_after(std::time::Duration::from_millis(if ui::tv_layout() { 200 } else { 16 }));
        }
    }

    /// Changes a setting, saves it and applies it.
    pub fn set_prefs(&mut self, change: impl FnOnce(&mut prefs::Prefs), tx: &mut Tx) {
        let before = prefs::enrolled_map(&self.prefs);
        change(&mut self.prefs);
        self.prefs.normalize();
        let after = prefs::enrolled_map(&self.prefs);
        for key in prefs::ENROLLED_KEYS {
            if before.get(key) != after.get(key) { self.enrolled_dirty.insert(key.to_string()); }
        }
        self.save_prefs_checked();
        ui::set_glass(self.prefs.glass);
        haptics::set(self.prefs.haptics);
        self.apply_size();
        self.enrol_prefs();
        self.stir(tx);
        tx.instant();
    }

    pub fn apply_size(&mut self) {
        // Automatic is 100% on Android (phone and TV alike) and in the phone/TV layout
        // previews: a fit-to-width upscale (Fire TV's display width gave ~1.28) shrinks the
        // designed 960x540dp TV viewport and clips chrome. Explicit sizes still win here,
        // and plain desktop keeps the fit-to-width scale from on_ready.
        self.zoom = if let Some(zoom) = ui::scene_zoom() {
            zoom
        } else if self.prefs.size != 0 {
            self.prefs.size as f32 / 100.0
        } else if cfg!(target_os = "android") || ui::tv_layout() || ui::forced_phone() {
            1.0
        } else {
            self.fit_zoom
        };
    }

    /// The background's mode: off, clock (Rune's frame clock) or live (a 30 Hz Live value). The Background setting
    /// picks it — through `effective_background`, so an unchosen TV/Android-arm32 default is off and the waves
    /// shader/timers never start; `JASKTV_WAVES` overrides it, for measuring.
    pub fn waves_mode(&self) -> &'static str {
        // Moving waves would redraw every scene of the website's all the time.
        #[cfg(all(target_arch = "wasm32", feature = "demo"))]
        if demo::still() { return "off"; }
        match ui::waves_env() { Some(m) => m, None => match self.prefs.effective_background(ui::tv_layout()) { 2 => "off", 1 => "still", _ => "live" } }
    }

    pub fn select(&mut self, d: Dest, tx: &mut Tx) {
        ui::shortcuts::leaving(self, d);
        self.stir(tx);
        tx.instant();
        let was_text_focused = tx.text_focused();
        if was_text_focused { tx.blur(); }
        self.tv_context = None;
        self.tv_focus_ctx = None;
        self.cancel_tv_holds();
        self.reset_tv_scroll();
        self.clear_card_grow();
        self.last_card_row = None;
        self.skip_row_memory_once = None;
        let was = self.dest;
        if d != Dest::Settings { self.rec.streams_open = false; }
        if was != d { self.rec.ask = None; self.rec.open = None; }
        let route_changed = was != d || !self.open.is_empty() || self.personal_collection.is_some()
            || !self.search_closed();
        if route_changed { self.images.on_route_change(); }
        // A route change invalidates the async startup cached-view preload: its results
        // were read for the route/account at launch and must not land on this one.
        self.cached_preload_gen = self.cached_preload_gen.wrapping_add(1);
        self.dest = d;
        if was != d {
            self.hero_at = self.clock;
            self.hero_visible = [false; 3];
            // Rotating-carousel active indices are per-destination memory: a destination
            // change resets them, but open_card/back/person/collection visits preserve them.
            self.carousel_active.clear();
        }
        self.personal_collection = None;
        (self.search_open, self.search_over) = (false, Default::default());
        if self.tv_keys && self.tv_field_key == "search" { self.close_tv_keyboard(); }
        // Live TV opens on its tab, not on the page last left inside it.
        self.live.close();
        if d.is_live_page() && !stage_static_client() { self.poll_live(tx); }
        self.downloads_open = false;
        self.menu = None;
        self.focus_back = None;
        self.dismiss_show_sources();
        self.open.clear();
        // Going to a page leaves the search, whichever page it is.
        self.query = TextEdit::new("");
        self.searched.clear();
        self.search_due = None;
        self.search_generation = self.search_generation.wrapping_add(1);
        net::cancel_search();
        self.results = None;
        self.found = Found::default();
        self.bump_listing_rev();
        // Search/phone-search state just cleared above (after `reset_tv_scroll`): re-sync the
        // header opacity against the cleared state (TV bar engaged; phone stays 1.0).
        self.sync_desktop_header();
        // Diagnostic static stages (C/D/F/G) navigate the fixture pages only: no loads.
        // Only this route's own payloads: the other home loads when visited, Home needs the
        // library (watching/watchlist/owned) but not the separate owned list, and Settings
        // drops the matching summary (its Refresh button asks on demand) — firing every tab's
        // loads at once saturated core/network on the route change itself.
        if !stage_static_client() {
            if let Some(i) = d.home() { self.load_home(i, tx.clock()); }
            if d == Dest::Library { self.manage.turned_to(); self.load_library(); self.load_owned(); }
            if d == Dest::Home { self.load_library(); }
            if d == Dest::Settings {
                self.settings_page = None; self.settings_form = None; self.adding_playlist = false; self.settings_remove = None;
                self.page_scroll[self.scroll_slot()] = 0.0;
                if self.in_account() { self.load_account_devices(); }
                self.load_playlists(); self.load_settings_keys(); self.load_server_health(); self.load_discovered();
                self.load_servers(); self.load_integrations(); self.load_mdblist(); self.load_catalogs(); self.load_found_service(); }
        }
        // The selected top tab / sidebar row is the destination's stable focus. A nav press keeps
        // its own focus (the element stays mounted); a programmatic route change or leaving a text
        // field moves focus there. There is deliberately no autofocus on nav rows any more: when
        // focus is lost inside a page, the next arrow must not teleport back to the chrome.
        let key = match d {
            Dest::Settings => "nav-settings".to_string(),
            _ => format!("nav-{}", Dest::ALL.iter().position(|&x| x == d).unwrap_or(0)),
        };
        if ui::tv_layout() {
            if tx.focused() != Some(key.as_str()) {
                tx.focus_when_shown(key, true);
            }
        } else if !ui::desktop_layout() && (tx.focused().is_none() || was_text_focused) {
            tx.focus_when_shown(key, true);
        }
        // Whoever watches the website's screens sees each page opened for the first time, every time round.
        #[cfg(all(target_arch = "wasm32", feature = "demo"))]
        if demo::quiet() {
            // Every round begins alike: a page at its top, and Live TV on Sport.
            // A game opens there with its numbers, whose button is out of sight at the right.
            if d == Dest::Live { self.live.start_on(""); self.prefs.game_detail = ui::mac(); }
            let slot = self.scroll_slot();
            self.page_scroll[slot] = 0.0;
        }
        let y = self.page_scroll[self.scroll_slot()];
        tx.scroll_to_y("page", y);
    }

    // ---- TV focus context, long-press menu and text-entry keyboard --------------------------------

    /// Records what a long-press/Menu on the focused control should offer. UI focus callbacks call
    /// this when a card or episode gains focus; the key is checked again before opening the menu.
    pub fn set_card_context(&mut self, key: &str, card: &Card, watching: Option<&Watching>) {
        // What is live in the banner has no page and no copies: no menu, and not the one of the film before it.
        if card.key.starts_with("live|") { self.tv_focus_ctx = None; return; }
        // One shared clone each (see TvContextAction): this runs per focus gain, so the
        // actions must not deep-clone the card/watching per action on the arrow path.
        let card_rc = std::rc::Rc::new(card.clone());
        let watching_rc = watching.map(|w| std::rc::Rc::new((*w).clone()));
        let mut actions = Vec::new();
        if let Some(w) = &watching_rc {
            if w.play.is_some() { actions.push(TvContextAction::ResumeWatching(w.clone())); }
        }
        actions.push(TvContextAction::OpenTitle(card_rc.clone()));
        if card.tmdb.is_some() {
            actions.push(TvContextAction::ToggleWatchlist(card_rc.clone()));
            actions.push(TvContextAction::OpenSources {
                card: card_rc.clone(),
                episode: watching.and_then(|w| w.season.zip(w.episode)),
            });
        }
        if card.tmdb.is_some() || card.mine {
            // From Continue watching it is the episode there, so that the next one takes its place.
            let at = watching.and_then(|w| w.season.zip(w.episode));
            let on = at.is_some() || !card.seen();
            actions.push(TvContextAction::Watched(std::rc::Rc::new(Mark { card: card_rc.clone(), season: at.map(|a| a.0), episode: at.map(|a| a.1), on })));
        }
        if card.mine && watching.is_none() { actions.push(TvContextAction::Files(card_rc.clone())); }
        if let Some(w) = watching_rc.filter(|w| !w.identity.is_empty()) {
            actions.push(TvContextAction::RemoveWatching(w.clone()));
        }
        let subtitle = watching
            .map(|w| w.detail.as_deref().filter(|t| !t.is_empty())
                .or_else(|| w.left.as_deref().filter(|t| !t.is_empty()))
                .map(|t| t.to_string()).unwrap_or_else(|| w.card.title.clone()))
            .unwrap_or_else(|| card.year.map(|y| y.to_string()).unwrap_or_default());
        self.tv_focus_ctx = Some(TvFocusContext { key: key.to_string(), title: card.title.clone(), subtitle, actions });
    }

    /// Context for a title-page episode tile: choose sources or queue the default copy.
    pub fn set_title_episode_context(&mut self, key: &str, card: &Card, ep: &Episode) {
        let card_rc = std::rc::Rc::new(card.clone());
        let on = !ep.position.as_ref().is_some_and(|p| p.finished());
        let actions = vec![
            TvContextAction::QuickDownloadTitleEpisode { card: card_rc.clone(), season: ep.season, episode: ep.episode },
            TvContextAction::TitleEpisodeSources { season: ep.season, episode: ep.episode },
            TvContextAction::Watched(std::rc::Rc::new(Mark { card: card_rc, season: Some(ep.season), episode: Some(ep.episode), on })),
        ];
        let name = ep.name.clone().unwrap_or_default();
        let subtitle = crate::tf!("app.episodeNamed", "season" => ep.season, "episode" => ep.episode, "name" => name);
        self.tv_focus_ctx = Some(TvFocusContext { key: key.to_string(), title: card.title.clone(), subtitle, actions });
    }

    /// Context for a season of a title page. `seen`: every episode of it was watched.
    pub fn set_season_context(&mut self, key: &str, card: &std::rc::Rc<Card>, season: i64, name: &str, seen: bool) {
        let actions = vec![TvContextAction::Watched(std::rc::Rc::new(Mark { card: card.clone(), season: Some(season), episode: None, on: !seen }))];
        self.tv_focus_ctx = Some(TvFocusContext { key: key.to_string(), title: card.title.clone(), subtitle: name.into(), actions });
    }

    /// Context for an episode row in the show-sources overview: quick download + sources.
    pub fn set_show_episode_context(&mut self, key: &str, card: &Card, ep: &ShowEpisodeSource) {
        let mut actions = Vec::new();
        if ep.default.as_ref().is_some_and(|d| !d.key.is_empty()) {
            actions.push(TvContextAction::QuickDownloadEpisode { season: ep.season, episode: ep.episode });
        }
        actions.push(TvContextAction::TitleEpisodeSources { season: ep.season, episode: ep.episode });
        let name = ep.name.clone().unwrap_or_default();
        let subtitle = crate::tf!("app.episodeNamed", "season" => ep.season, "episode" => ep.episode, "name" => name);
        self.tv_focus_ctx = Some(TvFocusContext { key: key.to_string(), title: card.title.clone(), subtitle, actions });
    }

    /// Opens the context menu for the currently attached focused target (if any).
    pub fn open_tv_context_menu(&mut self) -> bool {
        if self.tv_context.is_some() { return true; }
        // Clone the menu payload out of the borrowed context first, so cancelling
        // the Up hold (a &mut self call) cannot overlap the immutable borrow.
        let menu = {
            let Some(ctx) = &self.tv_focus_ctx else { return false };
            if ctx.actions.is_empty() { return false; }
            TvContext { title: ctx.title.clone(), subtitle: ctx.subtitle.clone(), actions: ctx.actions.clone(), trigger: ctx.key.clone(), at: None }
        };
        self.cancel_up_hold();
        self.tv_context = Some(menu);
        true
    }

    /// The same, where the pointer is.
    pub fn open_context_menu_at(&mut self, x: f32, y: f32) {
        self.tv_context = None;
        if self.open_tv_context_menu() {
            if let Some(menu) = &mut self.tv_context { menu.at = Some([x, y]); }
        }
    }

    pub fn dismiss_tv_context(&mut self) {
        // Remember the originating card/episode: poll restores focus there on the next tick
        // (the modal's own restore can land on the first menu action, `ctx-0`).
        if let Some(ctx) = self.tv_context.take() {
            self.tv_context_restore = Some(ctx.trigger);
        }
        self.cancel_tv_holds();
    }

    /// True for keys that exist only inside the TV context menu modal (`ctx-0`, `ctx-1`, …):
    /// never a valid `focus_back` target, since the menu is gone once navigation happens.
    fn is_ctx_menu_key(key: &str) -> bool { key.starts_with("ctx-") }

    /// The key `back` should restore to after a navigation triggered from `tx`'s focus.
    /// Normally that is the focused key itself — but when the navigation comes from the
    /// context menu, focus sits on a `ctx-*` action (or another modal key), which unmounts
    /// with the menu: capturing it leaves Back with no focused element at all (verified
    /// live). Substitute the menu's originating card/episode trigger instead, from the
    /// pending restore, the open menu, or the attached focus context (in that order).
    fn capture_focus_back(&self, tx: &Tx) -> Option<String> {
        let trigger = self.tv_context_restore.as_deref()
            .filter(|t| !Self::is_ctx_menu_key(t))
            .or_else(|| self.tv_context.as_ref().map(|c| c.trigger.as_str()).filter(|t| !Self::is_ctx_menu_key(t)))
            .or_else(|| self.tv_focus_ctx.as_ref().map(|c| c.key.as_str()).filter(|t| !Self::is_ctx_menu_key(t)));
        let focused = tx.focused();
        // Context-menu involvement: a menu is open, a restore is pending (set by
        // `activate_tv_context` before it navigates), or focus is on a menu action.
        // A merely attached `tv_focus_ctx` from an earlier focus does not count, so an
        // ordinary pointer/keyboard open keeps capturing the pressed control.
        let context_involved = self.tv_context_restore.is_some() || self.tv_context.is_some()
            || focused.is_some_and(Self::is_ctx_menu_key);
        match focused {
            Some(k) if !context_involved => Some(k.to_owned()),
            Some(k) if !Self::is_ctx_menu_key(k) && trigger.is_none_or(|t| t == k) => Some(k.to_owned()),
            _ if context_involved => trigger.map(str::to_owned),
            _ => focused.map(str::to_owned),
        }
    }

    /// Clears the stored card-growth keys (keyboard focus + pointer hover). A stale key
    /// pre-grows a same-named card on the next page (`known-n`, `play`, …), so every route /
    /// player transition clears both before the new page's focus callbacks re-set them.
    fn clear_card_grow(&mut self) {
        self.hero_lit.set(0.0);
        self.card_grow_focus = None;
        self.card_grow_hover = None;
    }

    /// The stable nav focus key for a destination (`nav-settings` for Settings).
    fn dest_nav_key(d: Dest) -> String {
        match d {
            Dest::Settings => "nav-settings".to_string(),
            _ => format!("nav-{}", Dest::ALL.iter().position(|&x| x == d).unwrap_or(0)),
        }
    }

    /// Focus target after leaving the player: the open title's Play button, a person page's
    /// first stop, or the destination nav — always a key mounted on the view underneath.
    fn player_exit_key(&self) -> String {
        match self.open.last() {
            Some(o) if o.person.is_some() => match &o.person {
                Some((_, Some(page))) if page.bio.is_some() => "bio".to_string(),
                _ => "known-0".to_string(),
            },
            Some(_) => "play".to_string(),
            // Live TV has no title page: back on what was pressed to play.
            None if self.dest.is_live_page() && self.live.played_from.is_some() => self.live.played_from.clone().unwrap_or_default(),
            // So does what is played from the free titles' Discovery.
            None if self.hero_page() == Some(FREE_HERO) && self.live.played_from.as_ref().is_some_and(|k| k.starts_with("hero-") || k.starts_with("free-live|")) => self.live.played_from.clone().unwrap_or_default(),
            None => Self::dest_nav_key(self.dest),
        }
    }

    /// Shared player-exit cleanup (stop / finish_credits): no hold, context menu, attached
    /// context or card-growth key may leak into the page underneath, and keyboard focus
    /// lands on a mounted target with reveal instead of a dead player control.
    fn focus_player_exit(&mut self, tx: &mut Tx) {
        self.play_focus_pending = false;
        self.tv_context = None;
        self.tv_context_restore = None;
        self.tv_focus_ctx = None;
        self.cancel_tv_holds();
        self.clear_card_grow();
        if ui::tv_layout() || tx.focus_visible() {
            tx.focus_when_shown(self.player_exit_key(), true);
        }
    }

    /// Drops every pending TV hold (keyboard OK hold, pointer hold, hold ring and the arrow
    /// repeat throttle). Route changes and modal closes call this so a hold started on the
    /// previous page can never fire, tick or draw its ring on the next one.
    /// Publishes hold progress (0..1) as the ring head's live rotation (radians), so poll
    /// ticks repaint only the ring (`live_rotation` in `ui/tv.rs`) instead of marking the
    /// view changed and rebuilding the whole page at ~60 Hz during a hold.
    fn set_hold_progress(&self, progress: f32) {
        self.tv_hold_progress.set(hold_progress_angle(progress));
    }

    fn cancel_tv_holds(&mut self) {
        self.tv_ok_down = None;
        self.tv_long_fired = false;
        self.tv_hold_ring = None;
        self.tv_hold_progress.set(0.0);
        self.tv_pointer_hold = None;
        self.tv_repeat_at = None;
        self.tv_repeat_steps = 0;
        self.tv_last_move = None;
        self.cancel_up_hold();
    }

    /// Cancels the hold-Up-to-nav gesture outright (pointer takeover, other-key press,
    /// route/modal change, context-menu open): no jump can fire from it afterwards and
    /// no pending nav-top scroll survives it.
    fn cancel_up_hold(&mut self) {
        self.tv_up_hold = TvUpHold::Idle;
        self.up_to_nav_pending = None;
    }

    /// Whether the hold-Up jump is blocked right now: the player, a modal or sheet
    /// (including a title page's sources sheet — a dialog that owns its keys until
    /// closed), the on-screen keyboard, or a welcome/sign-in/QR overlay (ui.rs
    /// returns those pages without the route wrapper and its nav bar, so there is
    /// no top stop to jump to). Title/person pages themselves
    /// are not blocked: the nav bar is genuinely unmounted there (ui.rs mounts it
    /// only with no title open), so the jump targets their Back-button top stop
    /// instead (see the jump branch in poll). Settings and Live arm like anywhere
    /// else. (TV layout itself is checked by callers: the jump only arms inside the
    /// TV branch of `on_key`, and poll adds its own layout test.)
    fn up_hold_blocked(&self) -> bool {
        let blocked = self.play.is_some() || self.tv_typing() || self.tv_keyboard_system
            || self.show_sign_in || self.welcome_shown() || self.scanning_qr
            || self.pin_entry.is_some() || self.asking() || self.menu.is_some() || self.downloads_open || self.syncing_open || self.account_open || self.files_open() || self.tv_context.is_some()
            || self.open.last().is_some_and(|o| o.sources.is_some())
            || self.show_sources_open || self.show_season_download_open;
        #[cfg(linked)]
        let blocked = blocked || self.devices.covers();
        let blocked = blocked || self.taken.is_some();
        blocked
    }

    /// The page's `on_scroll_offset_state` callback reports the offset here; the TV bar
    /// dim and desktop title fade read it (phone/touch headers never dim), so it is
    /// stored and the sync runs.
    pub fn set_tv_scroll(&mut self, y: f32) {
        self.page_scroll_y = y;
        self.sync_tv_bar_opacity();
    }

    /// Drives the header-element dim for whichever layout is showing (see
    /// `sync_header_opacity`); kept as the TV-named entry for the scroll/focus/route
    /// call sites that have always used it.
    fn sync_tv_bar_opacity(&mut self) {
        self.sync_header_opacity();
    }

    /// Syncs the layout's header opacity: TV dims the bar row via `tv_bar_opacity`
    /// once the page is scrolled down, except while search/a menu is engaged — then it
    /// stays fully opaque. TV engaged means the search keyboard is open, a
    /// query/results are showing, a menu/popover is open (downloads, dropdown, TV
    /// context menu), or focus is in the top bar itself (`last_focus_key` on a `nav-`
    /// stop), and uses `header_opacity_target`'s curve (1.0 → 0.55 by ~96pt of scroll).
    /// Phone/touch never dims: `desktop_header_opacity` and
    /// `desktop_header_title_opacity` stay 1.0 so header rows are never
    /// opacity-isolated. Desktop browse: the title/back block binds
    /// `desktop_header_title_opacity` and fades all the way to exact 0.0 by ~96pt of
    /// scroll; search and the right-side circle dim to 0.55 like the TV bar. All are element
    /// opacity only — no shade, strip or gradient is drawn at the top edge.
    /// A Live is set only when its target moves by more than 1e-3, so scroll callbacks
    /// don't churn wakes.
    /// The Live guide is on screen: its controls and time ruler are pinned below the header and only its grid scrolls.
    pub(crate) fn live_guide_shown(&self) -> bool {
        self.dest.is_live_page() && self.open.is_empty() && self.live.guide_shown()
    }

    pub fn sync_desktop_header(&mut self) {
        self.sync_header_opacity();
    }

    fn sync_header_opacity(&mut self) {
        if ui::tv_layout() {
            let engaged = self.search_focus
                || self.search_open
                || self.tv_keys
                || !self.searched.is_empty()
                || self.results.is_some()
                || self.downloads_open
                || self.syncing_open
                || self.account_open
                || self.menu.is_some()
                || self.tv_context.is_some()
                || ui::is_tv_nav_focus(self.last_focus_key.as_deref());
            let target = header_opacity_target(self.page_scroll_y, engaged);
            if (self.tv_bar_opacity.get() - target).abs() > 1e-3 { self.tv_bar_opacity.set(target); }
            let (header, title) = desktop_header_targets(true, false, self.page_scroll_y, false);
            if (self.desktop_header_opacity.get() - header).abs() > 1e-3 { self.desktop_header_opacity.set(header); }
            if (self.desktop_header_title_opacity.get() - title).abs() > 1e-3 { self.desktop_header_title_opacity.set(title); }
            return;
        }
        if ui::phone_layout() {
            // Phone/touch headers never dim: keep both at 1.0 so they are never
            // opacity-isolated (blur glass inside can keep sampling the page).
            let (header, title) = desktop_header_targets(false, true, self.page_scroll_y, false);
            if (self.desktop_header_opacity.get() - header).abs() > 1e-3 { self.desktop_header_opacity.set(header); }
            if (self.desktop_header_title_opacity.get() - title).abs() > 1e-3 { self.desktop_header_title_opacity.set(title); }
            return;
        }
        // Desktop browse: the title/back block fades to 0 with scroll; search and the circle beside it dim.
        // Nothing scrolls under it on the Live guide, so there it stays as it is.
        let scroll_y = if self.live_guide_shown() { 0.0 } else { self.page_scroll_y };
        let engaged = self.search_focus || !self.search_closed();
        let (header, target) = desktop_header_targets(false, false, scroll_y, engaged);
        let tabs = ui::live_header_tabs(self);
        let target = if tabs { desktop_header_title_opacity_target(scroll_y * 96.0 / LIVE_TITLE_GONE) } else { target };
        if tabs {
            let (bright, x) = (if self.live.tabs_over { 1.0 } else { header }, if scroll_y >= LIVE_TITLE_GONE { -ui::LIVE_TABS_SLIDE } else { 0.0 });
            if (self.live_tabs_opacity.get() - bright).abs() > 1e-3 { self.live_tabs_opacity.set(bright); }
            let glass = (scroll_y / LIVE_TITLE_GONE).clamp(0.0, 1.0);
            if (self.live_tabs_glass.get() - glass).abs() > 1e-3 { self.live_tabs_glass.set(glass); }
            if (self.live_tabs_offset.get()[0] - x).abs() > 1e-2 { self.live_tabs_offset.set([x, 0.0]); }
        }
        if (self.desktop_header_opacity.get() - header).abs() > 1e-3 { self.desktop_header_opacity.set(header); }
        let current = self.desktop_header_title_opacity.get();
        // Always land on exact 0/1 endpoints rather than leaving a sub-1e-3 ghost: Rune's
        // focus and hit gates key off opacity > 0.0 / > 0.001, so exact 0 disables the
        // faded title/back interactions without rebuilding or changing the animation.
        if (current - target).abs() > 1e-3 || (target == 0.0 && current != 0.0) || (target == 1.0 && current != 1.0) {
            self.desktop_header_title_opacity.set(target);
        }
    }

    /// Route change: re-sync header opacity (TV bar and desktop title; phone stays 1.0);
    /// kept as the route-change hook beside the other resets.
    fn reset_tv_scroll(&mut self) {
        self.sync_tv_bar_opacity();
    }

    /// Plays a TV navigation sound (0 = focus tick, 1 = select pop) when the TV layout is
    /// showing and the Navigation sounds preference is on. The device's own sonification
    /// volume still applies (Android SoundPool / the desktop audio clip player). Never in the player: they would
    /// play over the film at the system's full volume.
    pub fn play_nav_sound(&self, kind: u8) {
        if ui::tv_layout() && self.prefs.nav_sounds && self.play.is_none() { crate::sound::play(kind); }
    }

    /// Arms a pointer (mouse/touch) hold on `key` at press-down: `poll` advances
    /// `tv_hold_ring` from here and opens the key's context menu at ~550 ms (setting
    /// `tv_long_fired`, which the release path reads to suppress the primary press).
    /// Deliberately not gated on the TV layout, so cards can arm it on any platform;
    /// re-arming replaces any hold already in flight.
    pub fn pointer_hold_start(&mut self, key: &str, tx: &mut Tx) {
        // Frame clock, not `self.clock` (last poll's): a press handled after a delayed frame
        // must not inherit that frame's age when poll measures the 550 ms threshold.
        self.tv_pointer_hold = Some((key.to_string(), tx.clock()));
        // A pointer press takes over from any keyboard Up hold (its jump must not fire
        // underneath the pointer interaction).
        self.cancel_up_hold();
        if self.title_entry_at.is_some() { self.title_entry_touched = true; }
        // Reset the fired flag for this hold, unless a keyboard hold already fired and is
        // still awaiting its key-up (resetting would let poll fire the long-press twice).
        if self.tv_ok_down.is_none() { self.tv_long_fired = false; }
        self.tv_hold_ring = None;
        tx.wake_after(std::time::Duration::from_millis(16));
    }

    /// Ends the pointer hold on `key` at release, but only if it is still the hold in flight
    /// (a late release for a replaced hold must not cancel the current one). `tv_long_fired`
    /// is kept so the caller can tell a long-press (suppress the press) from a short click
    /// after the release; the next hold start or route change resets it.
    pub fn pointer_hold_end(&mut self, key: &str) {
        if self.tv_pointer_hold.as_ref().is_some_and(|(k, _)| k == key) {
            self.tv_pointer_hold = None;
            self.tv_hold_ring = None;
        }
    }

    /// A finger or mouse button going down on a card, and coming off it (a scroll taking over counts). The page
    /// draws only the ring, so unless one was showing nothing on it changed: every swipe starts on some card.
    pub fn pointer_hold(&mut self, key: &str, pressing: bool, tx: &mut Tx) {
        let ring = self.tv_hold_ring.is_some();
        if pressing { self.pointer_hold_start(key, tx); } else { self.pointer_hold_end(key); }
        if !ring { tx.live_only(); }
    }

    /// Cancels any pointer hold and its ring without touching the keyboard OK hold.
    pub fn clear_pointer_hold(&mut self) {
        self.tv_pointer_hold = None;
        self.tv_hold_ring = None;
    }

    /// Pure arrow-gate decision on event-arrival instants: fresh taps must be at least
    /// `MIN_TV_ARROW_STEP` after the last accepted move; repeats use the ramp (0.16 s easing
    /// to 0.06 s by accepted-repeat count). `checked_duration_since` so an out-of-order
    /// stamp reads as "just now" instead of panicking (std `Instant` semantics). Split out
    /// for unit tests.
    fn arrow_accepts(repeat: bool, at: rune::time::Instant, last_move: Option<rune::time::Instant>,
        last_repeat: Option<rune::time::Instant>, repeat_steps: u32) -> bool {
        let due = |last: rune::time::Instant, secs: f64| {
            at.checked_duration_since(last).is_some_and(|d| d >= std::time::Duration::from_secs_f64(secs))
        };
        if !repeat {
            return last_move.is_none_or(|last| due(last, MIN_TV_ARROW_STEP));
        }
        let interval = (0.16 - 0.02 * f64::from(repeat_steps)).max(0.06);
        last_repeat.is_none_or(|last| due(last, interval))
    }

    /// Moves TV focus one step on the page's grid (`nav_grid`). False leaves the key to Rune: off the grid,
    /// or a plain step along a row, whose cards are mounted a screen ahead and which Rune moves without a rebuild.
    fn grid_arrow(&mut self, key: &rune::Key, tx: &mut Tx) -> bool {
        use nav_grid::{Dir, Step};
        let dir = match key { rune::Key::Up => Dir::Up, rune::Key::Down => Dir::Down, rune::Key::Left => Dir::Left, rune::Key::Right => Dir::Right, _ => return false };
        let now = tx.clock();
        let focused = tx.focused().map(str::to_owned);
        let Some(at) = nav_grid::cursor(self.nav_pending.as_ref(), focused.as_deref(), now).map(str::to_owned) else { return false };
        let waiting = focused.as_deref() != Some(at.as_str());
        let step = nav_grid::step(&self.nav_rows.borrow(), &at, dir);
        if let Some((row, n)) = self.nav_rows.borrow().iter().find_map(|r| r.stops.iter().position(|k| *k == at).map(|n| (r, n))) {
            if row.carousel.is_none() { self.row_focus.insert(row.line.clone(), at.clone()); }
            self.nav_x = row.column(self.nav_x, n);
        }
        let to = match step {
            None => return false,
            Some(Step::Stay) => { if waiting { self.grid_ask_again(tx); } return true; }
            Some(Step::TopBar) => {
                self.nav_pending = None;
                tx.focus_when_shown(State::dest_nav_key(self.dest), true);
                return true;
            }
            Some(Step::To(to)) if !waiting && matches!(dir, Dir::Left | Dir::Right)
                && self.nav_rows.borrow().iter().find(|row| row.stops.contains(&to)).is_some_and(|row| row.carousel.is_some() && ui::nav_stop_drawn(row, &to)) => return false,
            Some(Step::To(to)) => to,
            Some(Step::Enter(r)) => ui::nav_row_target(self, &self.nav_rows.borrow()[r]),
        };
        self.nav_pending = Some(nav_grid::Pending { to: to.clone(), from: focused, at: now });
        self.grid_ask(to, tx);
        true
    }

    /// Scrolls the stop's row and card into place, which mounts them, and focuses it once it shows.
    fn grid_ask(&mut self, to: String, tx: &mut Tx) {
        self.skip_row_memory_once = Some(to.clone());
        let item = ui::episode_poster_reveal_key(&to);
        let row = ui::discovery_reveal_key(self, &item);
        let whole = self.nav_rows.borrow().iter().find(|r| r.stops.contains(&to)).and_then(|r| r.reveal.clone());
        if let Some(whole) = whole { tx.glide_into_view_in("page", whole); }
        tx.glide_into_view_in("page", row.clone());
        if row != item { tx.glide_into_view_in("page", item); }
        tx.focus_when_shown(to, true);
    }

    /// Rune drops a waiting focus request at any key press, so a press that moves nothing asks again.
    fn grid_ask_again(&mut self, tx: &mut Tx) {
        let Some(p) = &self.nav_pending else { return };
        let to = p.to.clone();
        if tx.focused() != Some(to.as_str()) && nav_grid::cursor(self.nav_pending.as_ref(), tx.focused(), tx.clock()) == Some(to.as_str()) {
            self.grid_ask(to, tx);
        }
    }

    /// Shared gate for TV arrow handlers that consume a key before the window key handler
    /// (rotating carousels, shelf-heading Down entry): fresh taps obey the `MIN_TV_ARROW_STEP`
    /// minimum interval between accepted browsing moves, while held repeats (OS repeats) use
    /// the faster ramp instead (first repeat accepted, then 0.16s easing to 0.06s) — the tap
    /// floor must not cap a held key, which is how scrolling reaches full repeat speed here.
    /// Only an accepted move cancels pending holds, marks the D-pad press for the focus tick
    /// sound and wakes poll. Returns false when this arrow should be consumed without
    /// moving. `repeat` is `tx.key_repeat()`.
    pub fn tv_arrow_gate(&mut self, repeat: bool, tx: &mut Tx) -> bool {
        if !ui::tv_layout() || self.play.is_some() { return true; }
        // Event-arrival time, not poll `clock`: keys queued through a delayed frame all see
        // the same poll clock, so later taps were dropped as if simultaneous. `input_time`
        // keeps each key's own arrival; the handler-time fallback covers headless/synthetic
        // delivery (no stamped arrival).
        let at = tx.input_time().unwrap_or_else(rune::time::now);
        if !Self::arrow_accepts(repeat, at, self.tv_last_move, self.tv_repeat_at, self.tv_repeat_steps) { return false; }
        self.note_accepted_arrow(repeat, at, tx);
        true
    }

    /// Bookkeeping for an accepted browsing arrow move, split from the floor check in
    /// `tv_arrow_gate` so the fresh-Up hold arm can accept unconditionally (its
    /// keydown steps exactly once, bypassing the floor — see `up_fresh_bypasses_gate`)
    /// while recording precisely the same last-move/repeat/D-pad state a gated
    /// acceptance would. Only the capture handler calls this directly; element
    /// handlers never see Up (carousels are Left/Right, top-bar entry is Down).
    fn note_accepted_arrow(&mut self, repeat: bool, at: rune::time::Instant, tx: &mut Tx) {
        // Accepted move: cancel pending holds and advance the repeat state. The
        // hold-Up-to-nav state is deliberately NOT touched here: the capture-phase
        // key handler owns its lifecycle (it arms/restores `Tracking` around this
        // gate and cancels on other keys), and clearing it on an accepted move let
        // an element's gate call kill a jump latch mid-hold, after which the still-
        // held key's repeats stepped row by row again.
        self.tv_hold_ring = None;
        if self.tv_context.is_none() && !self.tv_long_fired {
            // Latch the cancelled OK hold (`tv_long_fired`): OS repeats of the still-held OK
            // must not start a new hold on the newly focused card, and its release is swallowed.
            if self.tv_ok_down.is_some() { self.tv_long_fired = true; }
            self.tv_ok_down = None;
            self.clear_pointer_hold();
        }
        if repeat {
            self.tv_repeat_at = Some(at);
            self.tv_repeat_steps = (self.tv_repeat_steps + 1).min(12);
        } else {
            self.tv_repeat_at = None;
            self.tv_repeat_steps = 0;
        }
        self.tv_last_move = Some(at);
        // The focus-tick marker stays on the poll clock (poll compares it against `now`).
        self.tv_dpad_at = Some(tx.clock());
        tx.wake_after(std::time::Duration::from_millis(16));
    }

    fn resume_watching(&mut self, item: Watching, tx: &mut Tx) {
        let Some(mut play) = item.play.clone() else { self.open_card(item.card, tx); return; };
        if play.tmdb.is_none() { play.tmdb = item.card.tmdb; }
        if !play.show && item.card.show { play.show = true; }
        if play.season.is_none() && play.episode.is_none() { play.season = item.season; play.episode = item.episode; }
        let next = play.next.clone();
        haptics::say(Feel::Press);
        self.play(play, next);
    }

    /// Runs one action picked from the TV context menu and closes the menu.
    pub fn activate_tv_context(&mut self, action: TvContextAction, tx: &mut Tx) {
        let trigger = self.tv_context.take().map(|c| c.trigger);
        self.cancel_tv_holds();
        // Publish the originating card/episode as the pending restore BEFORE the action
        // runs: navigating actions (`open_card`/`open_person`…) capture it via
        // `capture_focus_back` as their `focus_back` (focus here is on the `ctx-*` menu
        // action, which unmounts and would strand Back with no focused element), and
        // stay-on-page actions get poll's focus restore to it, as before.
        self.tv_context_restore = trigger;
        match action {
            TvContextAction::OpenTitle(card) => self.open_card((*card).clone(), tx),
            TvContextAction::ResumeWatching(item) => self.resume_watching((*item).clone(), tx),
            TvContextAction::ToggleWatchlist(card) => self.toggle_watchlist((*card).clone()),
            TvContextAction::RemoveWatching(item) => {
                // The originating card is being removed: no restore target this page.
                self.tv_context_restore = None;
                self.remove_watching((*item).clone());
            }
            TvContextAction::OpenSources { card, episode } => {
                let already_open = self.open.last().is_some_and(|o| o.person.is_none() && o.card.tmdb == card.tmdb && o.card.show == card.show);
                if !already_open { self.open_card((*card).clone(), tx); }
                if card.show {
                    if let Some(ep) = episode { self.show_sources(Some(ep)); } else { self.open_show_sources(); }
                } else {
                    self.show_sources(episode);
                }
            }
            TvContextAction::TitleEpisodeSources { season, episode } => self.show_sources(Some((season, episode))),
            TvContextAction::Files(card) => self.open_files(&card),
            TvContextAction::Watched(mark) => self.mark_watched(&mark),
            TvContextAction::LiveStreams(offer) => {
                let from = self.tv_context_restore.take();
                self.choose_stream_from((*offer).clone(), from, tx);
            }
            // The remote goes back to the programme after it, not to this menu.
            TvContextAction::LiveChannel(key) => {
                let from = self.tv_context_restore.take();
                self.watch_tv(&key);
                self.live.played_from = from;
            }
            TvContextAction::LivePast { title, channel, key, start, end } => {
                let from = self.tv_context_restore.take();
                self.watch_past(&title, &channel, &key, start, end);
                self.live.played_from = from;
            }
            TvContextAction::LiveRemind(r) => self.toggle_reminder((*r).clone()),
            TvContextAction::QuickDownloadEpisode { season, episode } => self.quick_download_episode(season, episode),
            TvContextAction::QuickDownloadTitleEpisode { card, season, episode } => self.quick_download_title_episode(&*card, season, episode),
        }
    }

    /// Opens the in-app TV keyboard for a field key ("search" or a Settings/sign-in field key).
    pub fn open_tv_keyboard(&mut self, field: &'static str) {
        if field == "search" { self.open.clear(); }
        self.tv_field_key = field;
        self.tv_keys = true;
        self.tv_keyboard_shift = false;
        self.tv_keyboard_system = false;
        self.cancel_tv_holds();
        // Search engaged: the TV bar restores to full opacity (see `sync_header_opacity`).
        self.sync_desktop_header();
    }

    /// The keyboard is over the page, for a field. The search's own keys stand beside its results and are part of the page.
    pub(crate) fn tv_typing(&self) -> bool { self.tv_keys && (self.tv_field_key != "search" || self.tv_keyboard_system) }

    /// A TV's search, with the remote on its first key.
    /// No search is up.
    pub(crate) fn search_closed(&self) -> bool { !self.search_open && self.results.is_none() && self.searched.is_empty() }

    /// The search page, over whatever is there now.
    pub(crate) fn begin_search(&mut self) {
        self.live.clear_preview();
        // From a title it found, back to what was found.
        if self.search_open { self.open.clear(); return; }
        self.search_open = true;
        self.search_over = (std::mem::take(&mut self.open), self.page_scroll_y);
        self.filter_search();
        self.dismiss_show_sources();
        self.images.on_route_change();
        self.set_tv_scroll(0.0);
        self.sync_desktop_header();
    }

    /// What a search looks through at first: in the Library what is there, everywhere else everything.
    fn filter_search(&mut self) {
        self.search_type = ui::FIND_ALL;
        self.search_scope = u8::from(self.dest == Dest::Library && self.library.as_ref().is_some_and(|l| !l.owned.is_empty()));
    }

    /// Out of the search, to the page it was opened over, where it was.
    pub(crate) fn close_search(&mut self, tx: &mut Tx) {
        self.search_open = false;
        self.search_focus = false;
        self.query = TextEdit::new("");
        self.searched.clear();
        (self.search_due, self.search_waits, self.search_whole) = (None, 0, false);
        self.search_generation = self.search_generation.wrapping_add(1);
        net::cancel_search();
        (self.results, self.found) = (None, Found::default());
        let (open, y) = std::mem::take(&mut self.search_over);
        self.open = open;
        self.bump_listing_rev();
        self.images.on_route_change();
        if tx.text_focused() { tx.blur(); }
        tx.instant();
        if y > 0.0 { tx.scroll_to_y("page", y); }
        self.set_tv_scroll(y);
        self.sync_desktop_header();
    }

    pub(crate) fn open_tv_search(&mut self, tx: &mut Tx) {
        if self.search_closed() { self.filter_search(); }
        self.open_tv_keyboard("search");
        tx.focus_when_shown("kb-a", true);
    }

    /// Out of a TV's search, to the page it was opened over.
    fn leave_tv_search(&mut self, tx: &mut Tx) {
        self.close_tv_keyboard();
        self.query = TextEdit::new("");
        tx.focus_when_shown("nav-search", true);
    }

    /// The keys are there with the results, and gone while a title or a film is open over them.
    fn keep_tv_search(&mut self) {
        if !ui::on_tv() || self.tv_typing() { return; }
        let clear = self.open.is_empty() && self.play.is_none();
        if self.tv_keys && !clear { self.close_tv_keyboard(); }
        else if !self.tv_keys && clear && !self.searched.is_empty() && !self.query.text.trim().is_empty() { self.open_tv_keyboard("search"); }
    }

    pub fn close_tv_keyboard(&mut self) {
        self.tv_keys = false;
        self.tv_keyboard_system = false;
        self.tv_keyboard_shift = false;
        self.cancel_tv_holds();
        self.sync_desktop_header();
    }

    fn tv_edit_for(&mut self, key: &str) -> Option<&mut TextEdit> {
        Some(match key {
            "search" => &mut self.query,
            "jellyfin-address" | "server-address" => &mut self.server_address,
            "jellyfin-user" | "server-user" => &mut self.server_user,
            "jellyfin-password" | "server-password" => &mut self.server_password,
            "plex-token" => &mut self.server_token,
            "mdblist-key" => &mut self.mdblist_key_edit,
            "opensubtitles-user" => &mut self.found_service.user,
            "opensubtitles-password" => &mut self.found_service.password,
            "addon-address" => &mut self.addon_edit,
            "fix-name" => &mut self.manage.name,
            "folder-path" => &mut self.manage.path,
            "profile-name" => &mut self.profile_edit.as_mut()?.name,
            "tmdb-key" => &mut self.tmdb_key_edit,
            "omdb-key" => &mut self.omdb_key_edit,
            "pair-code" => &mut self.pair_code_edit,
            "room-code-input" => &mut self.room_code_edit,
            "approve-code" => &mut self.approve_code_edit,
            "server-addr" => &mut self.server_addr_edit,
            "server-secret" => &mut self.server_secret_edit,
            "pl-name" => &mut self.pl_name,
            "pl-url" => &mut self.pl_url,
            "pl-user" => &mut self.pl_user,
            "pl-pass" => &mut self.pl_pass,
            "pl-mac" => &mut self.pl_mac,
            "debrid-key" => &mut self.ext.debrid_key,
            _ => return None,
        })
    }

    pub fn tv_field_text(&self, key: &str) -> &str {
        match key {
            "search" => &self.query.text,
            "jellyfin-address" | "server-address" => &self.server_address.text,
            "jellyfin-user" | "server-user" => &self.server_user.text,
            "jellyfin-password" | "server-password" => &self.server_password.text,
            "plex-token" => &self.server_token.text,
            "mdblist-key" => &self.mdblist_key_edit.text,
            "opensubtitles-user" => &self.found_service.user.text,
            "opensubtitles-password" => &self.found_service.password.text,
            "addon-address" => &self.addon_edit.text,
            "fix-name" => &self.manage.name.text,
            "folder-path" => &self.manage.path.text,
            "profile-name" => self.profile_edit.as_ref().map_or("", |e| &e.name.text),
            "tmdb-key" => &self.tmdb_key_edit.text,
            "omdb-key" => &self.omdb_key_edit.text,
            "pair-code" => &self.pair_code_edit.text,
            "room-code-input" => &self.room_code_edit.text,
            "approve-code" => &self.approve_code_edit.text,
            "server-addr" => &self.server_addr_edit.text,
            "server-secret" => &self.server_secret_edit.text,
            "pl-name" => &self.pl_name.text,
            "pl-url" => &self.pl_url.text,
            "pl-user" => &self.pl_user.text,
            "pl-pass" => &self.pl_pass.text,
            "pl-mac" => &self.pl_mac.text,
            "debrid-key" => &self.ext.debrid_key.text,
            _ => "",
        }
    }

    pub fn tv_keyboard_char(&mut self, ch: char) {
        let key = self.tv_field_key;
        if let Some(edit) = self.tv_edit_for(key) {
            edit.text.push(ch);
        }
        if key == "search" {
            // Search updates on the next poll (already paced by search_due).
        }
    }

    pub fn tv_keyboard_backspace(&mut self) {
        let key = self.tv_field_key;
        if let Some(edit) = self.tv_edit_for(key) {
            edit.text.pop();
        }
    }

    pub fn tv_keyboard_clear(&mut self) {
        let key = self.tv_field_key;
        if let Some(edit) = self.tv_edit_for(key) {
            edit.text.clear();
        }
    }

    /// Replaces the active TV keyboard field with text sent from a paired remote device.
    pub fn tv_set_field_text(&mut self, text: String) {
        let key = self.tv_field_key;
        if let Some(edit) = self.tv_edit_for(key) {
            edit.text = text;
        }
    }

    /// Queues core's default episode source for a title-page episode without opening the overview.
    pub fn quick_download_title_episode(&mut self, card: &Card, season: i64, episode: i64) {
        let Some(tmdb) = card.tmdb else {
            self.show_quick_note = Some(crate::t!("No downloadable source for this episode.").into());
            return;
        };
        if !card.show { return; }
        self.show_quick_note = Some(crate::t!("Starting download…").into());
        let asked_tmdb = tmdb;
        net::get(&self.handle, &format!("/api/show-sources/{tmdb}"), move |s: &mut State, r: Result<ShowSources, String>, _| {
            let default = r.ok().and_then(|list| {
                list.seasons.into_iter().flat_map(|season| season.episodes)
                    .find(|e| e.season == season && e.episode == episode)
                    .and_then(|e| e.default)
            }).filter(|d| !d.key.is_empty());
            let Some(def) = default else {
                s.show_quick_note = Some(crate::t!("No downloadable source for this episode.").into());
                return;
            };
            let mut body = serde_json::json!({ "key": &def.key, "tmdb": asked_tmdb, "show": true, "season": season, "episode": episode, "version": def.version });
            if let Some(title) = def.episode_title.clone() { body["episodeTitle"] = title.into(); }
            let (body, place) = s.save_body(body, &def.key);
            net::post_then(&s.handle, "/api/save", body, move |s: &mut State, r, _| {
                haptics::answered(&r);
                s.show_quick_note = Some(s.saved(&r, &place, None));
                s.load_downloads();
            });
        });
    }

    pub fn load_card_imdb_score(&mut self, title: (bool, i64)) {
        // Once a session, those known from before too: a score changes in its first weeks.
        if !self.card_scores_asked.insert(title) { return; }
        let (show, id) = title;
        let kind = if show { "show" } else { "movie" };
        net::get(&self.handle, &format!("/api/scores/{kind}/{id}"), move |s, result: Result<serde_json::Value, String>, tx| {
            let known = s.card_imdb_scores.get(&title);
            let score = match result {
                Ok(v) => v["imdb"].as_str().map(str::to_owned),
                Err(_) => { s.card_scores_asked.remove(&title); None }
            };
            // What was known stays when there is no answer.
            if known == Some(&score) || known.is_some() && score.is_none() { tx.live_only(); return; }
            s.card_imdb_scores.insert(title, score);
            s.images.redraw_soon(tx);
        });
    }

    /// An anime card came into sight.
    pub fn load_anime_score(&mut self, title: (bool, i64)) {
        if self.anime_scores.get(&title) == Some(&None) { self.load_card_imdb_score(title); }
        if !self.anime_scores_asked.insert(title) { return; }
        self.anime_wanted.push(title);
        self.ask_anime_scores();
    }

    fn ask_anime_scores(&mut self) {
        if self.anime_asking || self.anime_wanted.is_empty() { return; }
        self.anime_asking = true;
        let some: Vec<(bool, i64)> = self.anime_wanted.drain(..self.anime_wanted.len().min(100)).collect();
        let names: Vec<String> = some.iter().map(|t| score_key(*t)).collect();
        net::post_then(&self.handle, "/api/anime/scores", serde_json::json!({ "titles": names }).to_string(), move |s, result, tx| {
            s.anime_asking = false;
            let mut changed = false;
            for title in some {
                match result.as_ref().ok().and_then(|v| v.get(score_key(title))) {
                    Some(score) => changed |= s.take_anime_score(title, score.as_i64()),
                    None => {
                        // Not now: the other scores meanwhile, and asked again when it next comes into sight.
                        s.anime_scores_asked.remove(&title);
                        if !s.anime_scores.contains_key(&title) { changed |= s.take_anime_score(title, None); }
                    }
                }
            }
            if changed { s.images.redraw_soon(tx); } else { tx.live_only(); }
            s.ask_anime_scores();
        });
    }

    /// Whether that is news.
    fn take_anime_score(&mut self, title: (bool, i64), score: Option<i64>) -> bool {
        if score.is_none() { self.load_card_imdb_score(title); }
        self.anime_scores.insert(title, score) != Some(score)
    }

    pub fn load_card_artwork(&mut self, title: (bool, i64)) {
        if self.card_artwork.contains_key(&title) { return; }
        self.card_artwork.insert(title, None);
        let (show, id) = title;
        let kind = if show { "show" } else { "movie" };
        net::get(&self.handle, &format!("/api/card-art/{kind}/{id}"), move |s, result: Result<CardArtwork, String>, tx| {
            s.images.redraw_soon(tx);
            match result {
                Ok(art) => {
                    if let Some(src) = &art.backdrop { s.images.request(&s.handle, &net::wide(src), false); }
                    s.card_artwork.insert(title, Some(art));
                }
                Err(_) => { s.card_artwork.remove(&title); }
            }
        });
    }

    fn warm_shelf(&self, shelf: &Shelf) {
        let wide = shelf.style == "wide";
        // Speculative ahead-warmed art competes with the visible cards' own foreground
        // requests (and their decodes) on Fire TV/phone: warm a shorter run there. Visible
        // cards still request their own art via `on_visible` at full priority.
        let (wide_n, poster_n) = if ui::phone_layout() { (2, 2) }
            else if cfg!(target_os = "android") || ui::tv_layout() { (2, 4) }
            else { (5, 10) };
        for card in shelf.items.iter().take(if wide { wide_n } else { poster_n }) {
            if let Some(url) = ui::card_image(card, wide) {
                self.images.request(&self.handle, &url, true);
            }
        }
    }

    fn warm_art(&self, card: &Card, details: Option<&Details>, ahead: bool) {
        let backdrop = card.backdrop.as_ref().or_else(|| details?.backdrop.as_ref()).or(card.poster.as_ref());
        let logo = details.and_then(|d| d.logo.as_ref()).or(card.logo.as_ref());
        // As the page will ask for them (`ui::hero_art`), or they are fetched and decoded for nothing.
        let backdrop = backdrop.map(|b| if ui::phone_layout() { net::image(b, "w1280") } else { ui::hero_url(b, ui::window_width(), false) });
        for url in backdrop.into_iter().chain(logo.map(|l| net::image(l, "w500"))) { self.images.request(&self.handle, &url, ahead); }
    }

    /// Warm the Discovery home hero at the same rendition `ui::hero_art` asks for (the phone
    /// uses w780 instead of w1280 so cached/live home first paint does not wait on a large
    /// backdrop decode).
    fn warm_discovery_hero(&self, card: &Card, ahead: bool) {
        let backdrop = card.backdrop.as_ref().or(card.poster.as_ref());
        // The on-screen hero is the top art priority (`ui::hero_art` asks Focused): start
        // it at Focused immediately so a live/cached home's hero is not waiting behind
        // card/first-shelf Visible requests. An off-route home stays Speculative.
        let priority = if ahead { net::ImagePriority::Speculative } else { net::ImagePriority::Focused };
        if let Some(src) = backdrop { self.images.request_prio(&self.handle, &ui::hero_url(src, ui::window_width(), ui::phone_layout()), priority); }
        if let Some(logo) = card.logo.as_ref() { self.images.request_prio(&self.handle, &net::image(logo, "w500"), priority); }
    }

    fn title(&mut self, card: Card) -> Open {
        let entry = Open { card, page: None, season: 1, downloaded_only: false, guide: vec![], late: true, sources: None, person: None };
        if stage_static_client() { return entry; } // diagnostic: fixture cards never fetch a title page
        let Some(id) = entry.card.tmdb else {
            if entry.card.mine {
                let key = entry.card.key.clone();
                net::get(&self.handle, &format!("/api/owned-title?key={}", enc(&key)), move |s: &mut State, r: Result<TitlePage, String>, tx| {
                    if s.open.is_empty() { tx.live_only(); } // as below
                    if r.is_err() { s.page_retry = Some(s.clock + 3.0); }
                    if let Ok(page) = r { s.take_owned_title(&key, page); }
                });
            }
            return entry;
        };
        let show = entry.card.show;
        let matches = move |o: &Open| o.card.tmdb == Some(id) && o.card.show == show;
        let stamp = self.clock;
        self.titles.retain(|(at, _)| stamp - at < 120.0);
        if let Some((_, cached)) = self.titles.iter().find(|(_, o)| matches(o)) {
            let entry = Open { card: entry.card, late: cached.page.as_ref().is_none_or(|p| p.waits_for("details")), ..cached.clone() };
            if let Some(page) = &entry.page { crate::ui::live::remember_title_page(page); }
            self.warm_art(&entry.card, entry.page.as_ref().and_then(|p| p.details.as_ref()), false);
            return entry;
        }
        self.warm_art(&entry.card, None, false);
        if self.titles.len() == 64 { self.titles.pop_front(); }
        self.titles.push_back((stamp, entry.clone()));
        self.ask_title(stamp, show, id, true);
        entry
    }

    /// An owned title's answer: remembers its playable entries for the Multiview chooser and fills its open page.
    fn take_owned_title(&mut self, key: &str, page: model::TitlePage) {
        crate::ui::live::remember_title_page(&page);
        let season = page.merged().first().map(|(e, _)| e.season).unwrap_or(1);
        for o in self.open.iter_mut().filter(|o| o.card.key == key) { o.season = season; o.page = Some(page.clone()); }
    }

    /// What core has at hand comes first (`now`), in a few milliseconds. Only when something of it is still to come is the
    /// whole page asked for, which waits for TMDB and the playlist.
    fn ask_title(&mut self, stamp: f64, show: bool, id: i64, now: bool) {
        let kind = if show { "show" } else { "movie" };
        net::get(&self.handle, &format!("/api/title/{kind}/{id}?{}{}", self.source_query(), if now { net::AT_HAND } else { "" }), move |s: &mut State, r, tx| {
            // Asked for ahead, while its card has focus: only an open title page shows any of it.
            if s.open.is_empty() { tx.live_only(); }
            if s.take_title(stamp, show, id, now, r) { s.ask_title(stamp, show, id, false); }
        });
    }

    /// Takes over an answer of [`Self::ask_title`]. True when the whole page is still to be asked for.
    fn take_title(&mut self, stamp: f64, show: bool, id: i64, now: bool, r: Result<TitlePage, String>) -> bool {
        let s = self;
        let matches = move |o: &Open| o.card.tmdb == Some(id) && o.card.show == show;
        let current = |(at, o): &(f64, Open)| *at == stamp && matches(o);
        let page = match r {
            Ok(page) => page,
            Err(_) if now => return true,
            Err(_) => { s.titles.retain(|item| !current(item)); s.page_retry = Some(s.clock + 3.0); return false }
        };
        crate::ui::live::remember_title_page(&page);
        let eps = page.merged();
        let season = page.continuation.as_ref().and_then(|w| w.season).or_else(|| eps.first().map(|(e, _)| e.season)).unwrap_or(1);
        if let Some((_, cached)) = s.titles.iter_mut().find(|item| current(item)) {
            cached.season = season;
            cached.page = Some(page.clone());
        }
        // The one under the search as well: `back` shows it again.
        for o in s.open.iter_mut().chain(s.search_over.0.iter_mut()).filter(|o| matches(o)) {
            // Its seasons aren't shown before its files are known, so none was chosen yet.
            if o.page.as_ref().is_none_or(|p| p.waits_for("files")) { o.season = season; }
            o.page = Some(page.clone());
        }
        if let Some(at) = s.title_pressed.filter(|_| s.open.last().is_some_and(matches)) {
            eprintln!("jasktv: title page {} ms after the press ({})", net::wall_ms() - at, if page.coming.is_empty() { "whole" } else { "what is at hand" });
            if page.coming.is_empty() { s.title_pressed = None; }
        }
        if !page.coming.is_empty() { return true; }
        s.read_copies(vec![], false);
        if let Some(id) = page.details.as_ref().and_then(|d| d.imdb.clone()) {
            if !s.imdb_scores.contains_key(&id) {
                s.imdb_scores.insert(id.clone(), None);
                net::get(&s.handle, &format!("/api/scores/{}", enc(&id)), move |s, result: Result<serde_json::Value, String>, tx| {
                    if s.open.is_empty() { tx.live_only(); }
                    match result {
                        Ok(v) => { s.imdb_scores.insert(id, v["imdb"].as_str().map(str::to_owned)); }
                        Err(_) => { s.imdb_scores.remove(&id); }
                    }
                });
            }
        }
        if let Some(d) = &page.details {
            if let Some((_, o)) = s.titles.iter().find(|item| current(item)) {
                s.warm_art(&o.card, Some(d), false);
            }
        }
        // Only shown for a show with nothing to play.
        if show && eps.is_empty() { s.fetch_guide(id, season); }
        if page.details.as_ref().is_some_and(|d| d.genres.iter().any(|g| g == "Animation")) { s.fetch_anime(show, id); }
        false
    }

    /// Asked once the page is up, which never waits for it. What can't be had now is asked the next time the title opens.
    fn fetch_anime(&mut self, show: bool, id: i64) {
        if self.anime_pages.contains_key(&(show, id)) { return; }
        self.anime_pages.insert((show, id), None);
        net::get(&self.handle, &format!("/api/anime/{}/{id}", if show { "show" } else { "movie" }), move |s, r: Result<ui::anime::Anime, String>, tx| {
            if s.open.is_empty() { tx.live_only(); }
            match r {
                Ok(a) if a.later.is_none() => {
                    if a.score.is_some() { s.anime_scores.insert((show, id), a.score); }
                    s.anime_pages.insert((show, id), Some(a));
                }
                _ => { s.anime_pages.remove(&(show, id)); }
            }
        });
    }

    pub fn open_card(&mut self, card: Card, tx: &mut Tx) {
        self.live.clear_preview();
        // Remember where focus was (the pressed card) so `back` can land on it again.
        // Via `capture_focus_back`: from the context menu that's the originating card,
        // never the focused `ctx-*` action (see helper).
        self.focus_back = self.capture_focus_back(tx);
        let keyboard_route = ui::tv_layout() || tx.focus_visible();
        let text_focused = tx.text_focused();
        // Desktop search stays mounted in the header; leaving it focused behind a title page trapped
        // every arrow. Route changes drop text focus before the new page mounts. A pressed card is left by the
        // focus too: it goes with its page, and Rune would hand its focus on to the search field.
        if text_focused || !keyboard_route { tx.blur(); }
        self.tv_context = None;
        self.tv_focus_ctx = None;
        self.cancel_tv_holds();
        self.reset_tv_scroll();
        self.clear_card_grow();
        self.last_card_row = None;
        self.skip_row_memory_once = None;
        // carousel_active intentionally preserved: returning from this title must land on
        // the same card at the shelf's fixed slot (cleared only by `select` on dest change).
        self.stir(tx);
        tx.instant();
        (self.hover, self.keys.lit) = (None, None);
        self.images.on_route_change();
        let entry = self.title(card);
        self.title_pressed = entry.page.is_none().then(net::wall_ms);
        self.open.push(entry);
        self.read_copies(vec![], false);
        self.downloads_open = false;
        self.menu = None;
        self.dismiss_show_sources();
        if !stage_static_client() { self.load_downloads(); }
        tx.scroll_to_y("page", 0.0);
        if keyboard_route { tx.focus_when_shown("play", true); }
        if keyboard_route {
            // Focus must be visible immediately on route entry (R3-14: focused=None
            // in the stage-C fixture, where page data — and therefore Play — never
            // arrives). The entry stop is mounted at once; this request supersedes
            // Play's for now, and poll upgrades to Play once data lands if untouched.
            // Keyboard routes only: pointer entry keeps today's no-request behaviour.
            self.title_entry_at = Some(tx.clock());
            self.title_entry_touched = false;
            let stop = title_entry_stop_key(self);
            tx.focus_when_shown(stop, true);
        }
    }

    pub fn open_ref(&mut self, r: &TitleRef, tx: &mut Tx) {
        let card = Card { key: format!("{}:{}", if r.movie { "movie" } else { "show" }, r.tmdb), title: r.title.clone(), poster: r.poster.clone(),
            year: r.year, rating: r.rating, tmdb: Some(r.tmdb), show: !r.movie, ..Default::default() };
        self.open_card(card, tx);
    }

    /// A person's page: their photo, the facts and biography TMDB has, and what they're known for.
    pub fn open_person(&mut self, p: &Person, tx: &mut Tx) {
        self.live.clear_preview();
        let keyboard_route = ui::tv_layout() || tx.focus_visible();
        // Remember the originating cast/crew card: `back` from the person page lands on it
        // (the title underneath), not on an unmounted nav key. (Browse carousel indices are
        // likewise preserved across this visit; only `select` on dest change clears them.)
        self.focus_back = self.capture_focus_back(tx);
        if tx.text_focused() { tx.blur(); }
        self.tv_context = None;
        self.tv_focus_ctx = None;
        self.cancel_tv_holds();
        self.reset_tv_scroll();
        self.clear_card_grow();
        self.stir(tx);
        tx.instant();
        (self.hover, self.keys.lit) = (None, None);
        self.images.on_route_change();
        let id = p.id;
        let card = Card { key: format!("person:{id}"), title: p.name.clone(), poster: p.photo.clone(), ..Default::default() };
        self.open.push(Open { card, page: None, season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: Some((id, None)) });
        self.downloads_open = false;
        self.menu = None;
        self.dismiss_show_sources();
        tx.scroll_to_y("page", 0.0);
        if keyboard_route {
            // Same immediate-focus rule as `open_card`: entry stop now, poll upgrades
            // to the person default (bio/known-0) once data lands untouched.
            self.title_entry_at = Some(tx.clock());
            self.title_entry_touched = false;
            let stop = title_entry_stop_key(self);
            tx.focus_when_shown(stop, true);
        }
        self.load_person(id);
    }

    fn load_person(&mut self, id: i64) {
        net::get(&self.handle, &format!("/meta/tmdb/person/{id}?append_to_response=combined_credits"), move |s: &mut State, r: Result<serde_json::Value, String>, _| {
            let Ok(v) = r else { s.page_retry = Some(s.clock + 3.0); return };
            let page = PersonPage::from_tmdb(&v);
            for o in s.open.iter_mut() {
                if let Some((pid, slot @ None)) = &mut o.person { if *pid == id { *slot = Some(page.clone()); } }
            }
        });
    }

    pub fn load_guide(&mut self, at: usize, season: i64) {
        let Some(id) = self.open.get(at).and_then(|o| o.card.tmdb) else { return };
        if let Some(o) = self.open.get_mut(at) { o.season = season; }
        self.fetch_guide(id, season);
    }

    fn fetch_guide(&self, id: i64, season: i64) {
        net::get(&self.handle, &format!("/api/season/{id}/{season}"), move |s: &mut State, r: Result<Vec<GuideEpisode>, String>, tx| {
            if s.open.is_empty() { tx.live_only(); } // as `title`
            let Ok(g) = r else {
                // A failed speculative guide must be retried on the next open.
                s.titles.retain(|(_, o)| {
                    let needs_guide = o.page.as_ref().is_some_and(|p| p.own.is_empty() && p.episodes.is_empty());
                    !(needs_guide && o.card.show && o.card.tmdb == Some(id) && o.season == season)
                });
                return;
            };
            for o in s.open.iter_mut().chain(s.titles.iter_mut().map(|(_, o)| o)) {
                if o.card.show && o.card.tmdb == Some(id) && o.season == season { o.guide = g.clone(); }
            }
        });
    }

    /// The art the background takes its colour from: the open title, the hero, the first search result or the first
    /// thing you're watching.
    fn current_art(&self) -> Option<&str> {
        fn pick(c: &Card) -> Option<&str> { c.poster.as_deref().or(c.backdrop.as_deref()) }
        if let Some(o) = self.open.last() { return pick(&o.card); }
        if let Some(r) = &self.results { return r.first().and_then(pick); }
        match self.dest {
            Dest::Movies | Dest::Shows => {
                let i = self.dest.home()?;
                if self.scope[i] == 1 { return self.owned_cards(i).iter().filter(|c| (i == 1) == c.show).find_map(pick); }
                let h = self.homes[i].as_ref()?;
                h.featured.get(self.hero[i] % h.featured.len().max(1)).and_then(pick)
            }
            Dest::Library | Dest::Home => self.watching.iter().find_map(|w| w.art.as_deref().or_else(|| pick(&w.card)))
                .or_else(|| self.library.as_ref().and_then(|l| l.watchlist.iter().chain(&l.owned).find_map(pick))),
            Dest::Live | Dest::Settings => None,
        }
    }

    /// Tints the background from `url`'s accent colour (worked out once per picture).
    fn tint(&mut self, url: String) {
        if stage_art_off() { return; } // diagnostic: no artwork fetch/decode for the accent either
        if let Some(a) = self.accents.get(&url) { self.ink_target = ink_tones(*a); return; }
        let small = net::image(&url, "w92");
        let key = url.clone();
        // Decode and pick the accent on a worker (small image, but this used to run its decode on
        // the UI thread); the answer applies only if this art is still the one showing.
        net::mapped(&self.handle, small,
            |bytes| bytes.and_then(|b| accent_of(&b)).unwrap_or([0x3A as f32 / 255.0, 0x5A as f32 / 255.0, 0x8C as f32 / 255.0]),
            move |s: &mut State, accent| {
                s.accents.insert(key.clone(), accent);
                if s.art.as_deref() == Some(key.as_str()) { s.ink_target = ink_tones(accent); }
            });
    }

    pub fn open_personal_collection(&mut self, collection: PersonalCollection, tx: &mut Tx) {
        self.live.clear_preview();
        self.focus_back = self.capture_focus_back(tx);
        self.personal_collection = Some(collection);
        self.images.on_route_change();
        self.personal_kind = match self.dest { Dest::Movies => 1, Dest::Shows => 2, _ => 0 };
        self.personal_sort = 0;
        self.personal_scroll = 0.0;
        self.downloads_open = false;
        self.menu = None;
        self.tv_context = None;
        self.tv_focus_ctx = None;
        self.cancel_tv_holds();
        self.reset_tv_scroll();
        self.clear_card_grow();
        self.last_card_row = None;
        self.skip_row_memory_once = None;
        self.dismiss_show_sources();
        if tx.text_focused() { tx.blur(); }
        tx.instant();
        tx.scroll_to_y("page", 0.0);
    }

    pub fn back(&mut self, tx: &mut Tx) {
        self.stir(tx);
        tx.instant();
        self.menu = None;
        self.tv_context = None;
        self.tv_focus_ctx = None;
        self.cancel_tv_holds();
        self.clear_card_grow();
        self.last_card_row = None;
        self.skip_row_memory_once = None;
        if tx.text_focused() { tx.blur(); }
        // Popping a title leaves the page its show overview belonged to.
        let popped = self.open.pop();
        let popped_person = popped.as_ref().is_some_and(|o| o.person.is_some());
        let popped_title = popped.is_some();
        let popped_collection = if !popped_title { self.personal_collection.take().is_some() } else { false };
        if popped_title {
            self.dismiss_show_sources();
        }
        // Set where an origin-card reveal is queued below: the trailing scrolls
        // (and poll's saved-scroll restore) must not queue after the reveals —
        // Rune applies scroll requests in queue order, so a later `scroll_to_y`
        // would silently override the reveal's positioning.
        let mut origin_revealed = false;
        if popped_title || popped_collection {
            self.reset_tv_scroll();
            self.images.on_route_change();
            if popped_person {
                // Back from a person page: land on the originating cast/crew card of the
                // title underneath (captured by `open_person`), else its Play button; with
                // no title underneath the origin is unmounted, so fall back to dest nav.
                if self.open.last().is_some_and(|o| o.person.is_none()) {
                    if let Some(key) = self.focus_back.take().filter(|k| !Self::is_ctx_menu_key(k)) {
                        // Reveal by Discovery row path first so an unmounted virtual row
                        // mounts, then by bare key so its horizontal column mounts too
                        // (the `media_card` end-card pattern in ui.rs); focus names the
                        // bare key. Off a virtualized Discovery page the reveal key is
                        // the bare key itself and only one reveal queues.
                        // An episode origin stop reveals by its poster item key
                        // (the episode stop lives inside that virtual item); focus
                        // still names the bare origin key.
                        let poster = ui::episode_poster_reveal_key(&key);
                        let reveal = ui::discovery_reveal_key(self, &poster);
                        tx.scroll_into_view_in("page", reveal.clone());
                        if reveal != poster { tx.scroll_into_view_in("page", poster.clone()); }
                        // Explicit origin restore: `back()` cleared `last_card_row`, so without
                        // this one-shot keyed skip `tv_follow` would treat the restored card as an
                        // entry from elsewhere and redirect it to the row's remembered card.
                        self.skip_row_memory_once = Some(key.clone());
                        tx.focus_when_shown(key, true);
                        origin_revealed = true;
                        self.back_reveal_at = Some(tx.clock());
                    } else if ui::tv_layout() || tx.focus_visible() {
                        tx.focus_when_shown("play", true);
                    }
                } else {
                    self.focus_back = None;
                    if ui::tv_layout() {
                        let key = Self::dest_nav_key(self.dest);
                        tx.focus_when_shown(key, true);
                    }
                }
            } else if let Some(key) = self.focus_back.take().filter(|k| !Self::is_ctx_menu_key(k)) {
                // Land back on the card/View all that opened this view (captured on open):
                // row-path reveal first for an unmounted virtual Discovery row, then the
                // bare key for its horizontal column, then focus the bare key (as above).
                // Episode origins reveal by their poster item key, as above; focus
                // still names the bare origin key.
                let poster = ui::episode_poster_reveal_key(&key);
                let reveal = ui::discovery_reveal_key(self, &poster);
                tx.scroll_into_view_in("page", reveal.clone());
                if reveal != poster { tx.scroll_into_view_in("page", poster.clone()); }
                // Explicit origin restore: protect it from `tv_follow`'s row-memory redirect
                // (see the person-origin branch above; keyed one-shot, so a hero origin
                // cannot leave a sticky skip for the next shelf landing).
                self.skip_row_memory_once = Some(key.clone());
                tx.focus_when_shown(key, true);
                origin_revealed = true;
                self.back_reveal_at = Some(tx.clock());
            } else if ui::tv_layout() && popped_title {
                let key = Self::dest_nav_key(self.dest);
                tx.focus_when_shown(key, true);
            }
        }
        // With an origin reveal queued, no trailing scroll: it would be applied
        // after the reveals and win, stranding the revealed card off-screen.
        // Without one, the old positioning stands (collection: its saved offset;
        // title: top, matching the dest-nav focus landing).
        if !origin_revealed {
            if popped_collection {
                tx.scroll_to_y("page", self.page_scroll[self.scroll_slot()]);
            } else if popped_title {
                tx.scroll_to_y("page", 0.0);
            }
        }
    }

    /// Reads what the open film's copies in the playlists are, one after another, so its Sources say so when they're
    /// opened. Core keeps what it learns: a film is read once. It stops when the page is left or something plays. Core
    /// says what it knows at once, and keeps the others in mind for when no device is in use (`missed`).
    fn read_copies(&mut self, mut missed: Vec<String>, mut learned: bool) {
        if self.play.is_some() || stage_static_client() { return; }
        // Once, when the whole page is there: its copies are read one after another.
        let Some(page) = self.open.last().filter(|o| !o.card.show && o.person.is_none()).and_then(|o| o.page.as_ref()).filter(|p| p.coming.is_empty()) else { return };
        let unread = |c: &&model::Copy| c.media_key.starts_with("movie|") && c.probe.is_none() && !self.probes.contains_key(&c.media_key) && !missed.contains(&c.media_key);
        let Some(key) = page.copies.iter().take(12).find(unread).map(|c| c.media_key.clone()).filter(|_| missed.len() < 12) else {
            if learned { self.choose_copy_again(); }
            return;
        };
        self.probes.insert(key.clone(), None);
        net::get(&self.handle, &format!("/api/probe?k={}", enc(&key)), move |s: &mut State, r: Result<model::Probe, String>, tx| {
            if s.sources.is_none() { tx.live_only(); }
            match r {
                Ok(p) => { s.probes.insert(key, Some(p)); learned = true; }
                Err(_) => { s.probes.remove(&key); missed.push(key); }
            }
            s.read_copies(missed, learned);
        });
    }

    /// What the open film's copies are is known now: the one Play takes may be another.
    fn choose_copy_again(&mut self) {
        let Some(id) = self.open.last().filter(|o| !o.card.show && o.person.is_none()).and_then(|o| o.card.tmdb) else { return };
        net::get(&self.handle, &format!("/api/title/movie/{id}?{}", self.source_query()), move |s: &mut State, r: Result<TitlePage, String>, _| {
            let Ok(new) = r else { return };
            for o in s.open.iter_mut().chain(s.titles.iter_mut().map(|(_, o)| o)).filter(|o| !o.card.show && o.card.tmdb == Some(id)) {
                if let Some(page) = &mut o.page { (page.copies, page.recommended) = (new.copies.clone(), new.recommended.clone()); }
            }
        });
    }

    fn show_sources(&mut self, episode: Option<(i64, i64)>) {
        let preference = self.source_query();
        if let Some(o) = self.open.last_mut() {
            let card = o.card.clone();
            let Some(tmdb) = card.tmdb else { return };
            o.sources = Some(SourcesSheet { episode, expanded: false });
            let mut path = format!("/api/sources/{}/{tmdb}?{preference}", if card.show { "show" } else { "movie" });
            if let Some((se, ep)) = episode { path.push_str(&format!("&s={se}&e={ep}")); }
            self.sources = None;
            self.sources_gen += 1;
            self.sources_target = Some(path.clone());
            self.source_filter = 0;
            self.source_expanded = None;
        self.source_copies = None;
            self.source_note = None;
            // Done copies live only in /api/downloads (the sheet's saving list drops them), so ask for them too.
            self.load_downloads();
            self.fetch_sources(&path, false);
            // Then again with Prowlarr's torrents and the playlists' file sizes (seconds the first time).
            self.fetch_sources(&path, true);
        }
    }

    /// On a stall, finds the playing title's Sources to know its size, length and any smaller copy that fits.
    fn ensure_slow_sources(&mut self, now: f64) {
        let Some(p) = &self.play else { return };
        if !p.stalled() || p.slow_seen || p.is_live() || p.is_past() { return; }
        let rated = self.dl.away.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|l| l.bps.is_some_and(|b| b.is_finite() && b > 0.0));
        if !rated { return; }
        let Some(tmdb) = p.item.tmdb else { return };
        let path = self.sources_path(tmdb, p.item.show, p.item.season.zip(p.item.episode));
        if self.sources.as_ref().is_some_and(|(at, _)| *at == path) { return; }
        if self.slow_sources_asked.as_ref().is_some_and(|(at, until)| *at == path && now < *until) { return; }
        let asked = path.clone();
        self.slow_sources_asked = Some((asked.clone(), now + 10.0));
        let key = p.item.media_key.clone();
        net::get(&self.handle, &asked.clone(), move |s: &mut State, r: Result<model::Sources, String>, tx| {
            if let Ok(list) = r {
                if s.play.as_ref().is_some_and(|p| p.item.media_key == key || p.copy.as_deref() == Some(key.as_str())) {
                    s.sources = Some((asked, list));
                    s.slow_sources_asked = None;
                    tx.wake_after(std::time::Duration::from_millis(16));
                }
            }
        });
    }

    /// Asks for the open dialog's sources; `full` adds torrents and sizes. A late answer for another title is dropped.
    pub fn fetch_sources(&mut self, path: &str, full: bool) { self.fetch_sources_with(path, full, false) }

    /// `addons` also asks the Stremio add-ons, which `full` does anyway.
    fn fetch_sources_with(&mut self, path: &str, full: bool, addons: bool) {
        self.sources_at = self.clock;
        let asked = path.to_string();
        let generation = self.sources_gen;
        let more = if full { "torrents=1" } else if addons { "addons=1" } else { "" };
        let target = if more.is_empty() { path.to_string() } else { format!("{path}{}{more}", if path.contains('?') { "&" } else { "?" }) };
        net::get(&self.handle, &target, move |s: &mut State, r: Result<model::Sources, String>, tx| {
            // Stale: the popover was retargeted or closed, or a new play began, since this was asked.
            if generation != s.sources_gen || s.sources_target.as_deref() != Some(asked.as_str()) { return; }
            let sheet_open = s.player_sources || s.open.last().is_some_and(|o| o.sources.is_some());
            // Focus target when no row can take it (failure/empty): the sheet's mounted Close/Back.
            let close_key = if s.show_sources_open && !s.player_sources { "sources-back" } else { "close-sources" };
            let Ok(list) = r else {
                // A failed ask for the current target: don't leave a fallback hanging on it.
                if s.fallback_pending && s.play.as_ref().is_some_and(|p| s.fallback_for.as_deref() == Some(p.item.media_key.as_str())) {
                    s.fallback_pending = false;
                    s.fallback_for = None;
                }
                if sheet_open && (ui::tv_layout() || tx.focus_visible()) {
                    tx.focus_when_shown(close_key, true);
                }
                return;
            };
            let open = sheet_open || s.fallback_pending;
            if !open || s.sources.as_ref().is_some_and(|(p, _)| *p != asked) { return; }
            // A quick answer never replaces a full one (it has no torrents).
            if !full && s.sources.as_ref().is_some_and(|(_, l)| l.torrents == "done") {
                if let Some((_, l)) = &mut s.sources {
                    l.saving = list.saving;
                    for existing in &mut l.sources {
                        if let Some(updated) = list.sources.iter().find(|row| row.key == existing.key) { *existing = updated.clone(); }
                    }
                }
                return;
            }
            // What each file is, the first dozen not torrents: core says it at once when it knows. A playlist's it reads
            // later, when no device is in use, as that takes the one stream (core's `may_look`).
            let keys: Vec<String> = list.sources.iter().filter(|x| !matches!(x.origin.as_str(), "torrent" | "addon") && x.probe.is_none())
                .map(|x| x.key.clone()).take(12).collect();
            for key in keys {
                if s.probes.contains_key(&key) { continue; }
                s.probes.insert(key.clone(), None);
                net::get(&s.handle, &format!("/api/probe?k={}", enc(&key)), move |s: &mut State, r: Result<model::Probe, String>, _| {
                    match r {
                        Ok(p) => { s.probes.insert(key, Some(p)); }
                        // Not read while the playlist's one stream was in use: asked again the next time the sheet opens.
                        Err(_) => { s.probes.remove(&key); }
                    }
                });
            }
            // First data for a still-open sheet: land focus on its emph row (playing, else
            // preferred, else first copy — the UI's autofocus row), or Close when empty.
            // Later (full) arrivals never steal focus the user has already moved.
            let first_arrival = s.sources.as_ref().is_none_or(|(_, l)| l.sources.is_empty() && !list.sources.is_empty());
            let focus_key = {
                let srcs = &list.sources;
                let playing = s.play.as_ref().map(|p| p.item.media_key.clone());
                srcs.iter().find(|x| Some(&x.key) == playing.as_ref())
                    .or_else(|| srcs.iter().find(|x| x.preferred))
                    .or_else(|| srcs.first())
                    .map(|x| format!("play-{}", x.key))
                    .unwrap_or_else(|| close_key.to_string())
            };
            // The add-ons are asked apart from Prowlarr, which takes longer than they do.
            let ask = !full && !addons && list.addons == "not asked";
            let another = s.play.as_ref().is_none_or(|p| list.sources.iter().any(|x| x.key != p.item.media_key && x.origin != "torrent" && !p.tried_sources.contains(&x.key)));
            if ask { s.fetch_sources_with(&asked, false, true); }
            s.sources = Some((asked, list));
            if first_arrival && sheet_open && (ui::tv_layout() || tx.focus_visible()) {
                tx.focus_when_shown(focus_key, true);
            }
            if s.fallback_pending && (another || !ask) { s.try_fallback_switch(tx); }
        });
    }

    /// Has the server download a source into its library; the dialog shows its progress.
    /// From the player's popover there may be no title page open (playback started from
    /// Continue watching), so the playing item itself supplies the identity then.
    pub fn save_source(&mut self, src: &model::Source, episode: Option<(i64, i64)>) {
        let (tmdb, show, episode) = if self.player_sources {
            let Some(p) = &self.play else { return };
            (p.item.tmdb, p.item.show, episode.or_else(|| p.item.season.zip(p.item.episode)))
        } else {
            let Some(o) = self.open.last() else { return };
            (o.card.tmdb, o.card.show, episode)
        };
        let body = serde_json::json!({ "key": src.key, "tmdb": tmdb, "show": show,
            "season": episode.map(|e| e.0), "episode": episode.map(|e| e.1), "version": src.version });
        let (body, place) = self.save_body(body, &src.key);
        self.source_note = Some(crate::t!("Starting download…").into());
        net::post_then(&self.handle, "/api/save", body, move |s: &mut State, r, _| {
                haptics::answered(&r);
            s.source_note = Some(s.saved(&r, &place, None).text);
            s.load_downloads();
            if let Some((path, _)) = s.sources.clone() { s.fetch_sources(&path, false); }
        });
    }

    /// Goes on with a smaller copy offered after a slow line to home stalled the first.
    pub fn play_smaller_copy(&mut self, src: &model::Source) {
        let Some(p) = &self.play else { return };
        let item = Playing {
            media_key: src.key.clone(), title: p.item.title.clone(), subtitle: p.item.subtitle.clone(),
            tmdb: p.item.tmdb, show: p.item.show, season: p.item.season, episode: p.item.episode,
            ..Default::default()
        };
        self.player_sources = false;
        self.switch_source(item);
    }

    /// Has the server save this copy for later, as any Download does (/api/save).
    pub fn save_slow_copy(&mut self, src: &model::Source) {
        let Some(p) = &self.play else { return };
        let body = serde_json::json!({ "key": src.key, "tmdb": p.item.tmdb, "show": p.item.show,
            "season": p.item.season, "episode": p.item.episode, "version": src.version });
        let (body, place) = self.save_body(body, &src.key);
        self.source_note = Some(crate::t!("Starting download…").into());
        let until = self.clock + 4.0;
        if let Some(p) = &mut self.play {
            p.slow_line = None;
            p.note = Some((crate::t!("Saving for later…").to_owned(), until));
        }
        net::post_then(&self.handle, "/api/save", body, move |s: &mut State, r, _| {
            haptics::answered(&r);
            let said = s.saved(&r, &place, None);
            s.load_downloads();
            let until = s.clock + 4.0;
            if let Some(p) = &mut s.play { p.note = Some((said.text, until)); }
        });
    }

    fn dismiss_sources(&mut self) {
        if let Some(o) = self.open.last_mut() { o.sources = None; }
        self.source_expanded = None;
        self.source_copies = None;
        self.reset_player_popovers();
        if let Some(p) = &mut self.play { p.shown_until = self.clock + 3.0; }
    }

    /// Opens the show-level Sources overview for the open title (shows with a known TMDB id only),
    /// replacing any per-episode Sources sheet on it. The per-episode sheet can still be opened
    /// from the overview (see `show_sources`); it leaves the overview open underneath.
    pub fn open_show_sources(&mut self) {
        let Some(o) = self.open.last() else { return };
        if !o.card.show { return; }
        let Some(tmdb) = o.card.tmdb else { return };
        let season = o.season;
        if let Some(o) = self.open.last_mut() { o.sources = None; }
        self.close_season_download();
        self.show_quick_note = None;
        self.show_sources_open = true;
        self.show_sources = None;
        self.sources = None;
        self.source_expanded = None;
        self.source_copies = None;
        self.show_sources_gen += 1;
        let path = format!("/api/show-sources/{tmdb}");
        self.show_sources_target = Some(path.clone());
        self.show_sources_season = season;
        // Done copies live only in /api/downloads (the overview's counts drop them), so ask for them too.
        self.load_downloads();
        self.fetch_show_sources(&path);
    }

    /// Asks for the show-level overview at `path`. A late answer for a retargeted/closed overview
    /// is dropped (generation + target, as `fetch_sources`). On success the chosen season is kept
    /// when the answer has it, else the open title's current season, else the first season (0: none).
    pub fn fetch_show_sources(&mut self, path: &str) {
        self.show_sources_at = self.clock;
        let asked = path.to_string();
        let generation = self.show_sources_gen;
        // The request borrows `path`, the closure owns `asked`: borrowing and moving the same
        // string in one call is E0505.
        net::get(&self.handle, path, move |s: &mut State, r: Result<model::ShowSources, String>, tx| {
            if generation != s.show_sources_gen || s.show_sources_target.as_deref() != Some(asked.as_str()) || !s.show_sources_open { return; }
            let Ok(list) = r else {
                if ui::tv_layout() || tx.focus_visible() { tx.focus_when_shown("close-show-sources", true); }
                return;
            };
            let has = |season: i64| list.seasons.iter().any(|x| x.season == season);
            if !has(s.show_sources_season) {
                let preferred = s.open.last().filter(|o| o.card.show).map(|o| o.season).filter(|&season| has(season));
                s.show_sources_season = preferred.or_else(|| list.seasons.first().map(|x| x.season)).unwrap_or(0);
            }
            s.show_sources = Some(list);
            // The modal mounted on its loading frame, so its first focus was Close. Once the
            // season chips exist, land on the selected season as intended for remote/keyboard.
            if !s.show_season_download_open && s.open.last().is_some_and(|o| o.sources.is_none()) {
                if ui::tv_layout() || tx.focus_visible() {
                    tx.focus_when_shown(format!("show-src-season-{}", s.show_sources_season), true);
                }
            }
        });
    }

    /// Closes the show-level overview and invalidates its in-flight answer; the data is kept
    /// (dropped on next open, which refetches). An open per-episode Sources sheet is left alone:
    /// navigation/playback callers close that through their own paths.
    pub fn dismiss_show_sources(&mut self) {
        self.close_season_download();
        self.show_quick_note = None;
        self.show_sources_open = false;
        self.show_sources_target = None;
        self.show_sources_gen += 1;
    }

    /// One-tap download of an episode using core's recommended copy for it (`ShowEpisodeSource.default`
    /// in the loaded show overview): posts /api/save like `save_source` (which the per-episode sheet
    /// still uses). No client-side done/active skip: the server dedups, and a failed copy re-queues.
    pub fn quick_download_episode(&mut self, season: i64, episode: i64) {
        let missing = |s: &mut State| s.show_quick_note = Some(crate::t!("No downloadable source for this episode.").into());
        let Some(o) = self.open.last() else { return missing(self) };
        if !o.card.show { return missing(self); }
        let Some(tmdb) = o.card.tmdb else { return missing(self) };
        let Some(ep) = self.show_sources.as_ref()
            .and_then(|list| list.seasons.iter().flat_map(|s| s.episodes.iter()).find(|e| e.season == season && e.episode == episode)) else { return missing(self) };
        let Some(def) = ep.default.as_ref().filter(|d| !d.key.is_empty()) else { return missing(self) };
        let title = def.episode_title.clone().or_else(|| ep.name.clone());
        let mut body = serde_json::json!({ "key": &def.key, "tmdb": tmdb, "show": true, "season": season, "episode": episode, "version": def.version });
        if let Some(title) = title { body["episodeTitle"] = title.into(); }
        let (body, place) = self.save_body(body, &def.key);
        self.show_quick_note = Some(crate::t!("Starting download…").into());
        net::post_then(&self.handle, "/api/save", body, move |s: &mut State, r, _| {
                haptics::answered(&r);
            s.show_quick_note = Some(s.saved(&r, &place, None));
            s.load_downloads();
        });
    }

    /// Opens the per-season picker (inside the show overview) for `season` of the open show:
    /// resets its list/selection/note and asks for that season's sources and files. The previously
    /// selected source id is kept when the answer still offers it; otherwise the best copy is
    /// picked (most downloadable episodes, then resolution, then playlist > server > jellyfin)
    /// and its exact sizes are fetched automatically (`select_show_season_source`).
    pub fn open_season_download(&mut self, season: i64) {
        let Some(o) = self.open.last() else { return };
        if !o.card.show { return; }
        let Some(tmdb) = o.card.tmdb else { return };
        self.show_sources_season = season;
        self.show_season_download_open = true;
        self.show_season_sources = None;
        self.show_season_episodes = Vec::new();
        self.show_season_note = None;
        self.show_quick_note = None;
        self.show_season_sizes_loading = false;
        self.show_season_gen += 1;
        self.show_season_sizes_gen += 1;
        let path = format!("/api/show-season-sources/{tmdb}/{season}");
        self.show_season_target = Some(path.clone());
        let generation = self.show_season_gen;
        let asked = path.clone();
        net::get(&self.handle, &path, move |s: &mut State, r: Result<model::ShowSeasonSources, String>, tx| {
            if generation != s.show_season_gen || s.show_season_target.as_deref() != Some(asked.as_str()) || !s.show_season_download_open { return; }
            let Ok(list) = r else {
                if ui::tv_layout() || tx.focus_visible() { tx.focus_when_shown("close-season-download", true); }
                return;
            };
            let previous = s.show_season_source.clone();
            s.show_season_sources = Some(list);
            let chosen = {
                let list = s.show_season_sources.as_ref().expect("just stored");
                let eligible = |src: &model::ShowSeasonSource| src.files.iter().any(|f| f.downloadable);
                let keep = previous.filter(|id| list.sources.iter().any(|x| &x.id == id && eligible(x)));
                keep.or_else(|| {
                    // First best in list order wins ties: `max_by_key` returns the *last* maximum,
                    // which picked an off-screen source while the shelf opens at index 0.
                    let mut best: Option<(&model::ShowSeasonSource, (usize, i64, i32))> = None;
                    for x in list.sources.iter().filter(|x| eligible(x)) {
                        let mut eps: Vec<i64> = x.files.iter().filter(|f| f.downloadable).map(|f| f.episode).collect();
                        eps.sort_unstable();
                        eps.dedup();
                        let rank = if x.origin == "playlist" || x.id.starts_with("pl:") { 3 } else { match x.origin.as_str() { "server" => 2, "jellyfin" | "emby" | "silo" | "plex" => 1, _ => 0 } };
                        let key = (eps.len(), x.resolution, rank);
                        if best.as_ref().map_or(true, |(_, k)| key > *k) { best = Some((x, key)); }
                    }
                    best.map(|(x, _)| x.id.clone())
                })
                .or_else(|| list.sources.first().map(|x| x.id.clone()))
            };
            if let Some(id) = chosen {
                s.select_show_season_source(id);
                let idx = s.show_season_sources.as_ref().and_then(|list| {
                    list.sources.iter().position(|x| Some(x.id.as_str()) == s.show_season_source.as_deref())
                }).unwrap_or(0);
                if ui::tv_layout() || tx.focus_visible() {
                    tx.focus_when_shown(format!("season-src-{idx}"), true);
                }
            }
        });
    }

    /// The sorted unique episode numbers the selected season source has files for (empty: none selected).
    fn show_season_source_episodes(&self) -> Vec<i64> {
        let Some(list) = &self.show_season_sources else { return Vec::new() };
        let Some(src) = self.show_season_source.as_ref()
            .and_then(|id| list.sources.iter().find(|x| &x.id == id)) else { return Vec::new() };
        let mut eps: Vec<i64> = src.files.iter().map(|f| f.episode).collect();
        eps.sort_unstable();
        eps.dedup();
        eps
    }

    /// Selects a show-copy source in the picker: selects all its episodes, then asks core for that
    /// source's exact sizes (`?source=<id>&sizes=1`). The answer replaces the season list; the
    /// episode selection is kept where the source still has those episodes (all, if none remain).
    pub fn select_show_season_source(&mut self, id: String) {
        self.show_season_source = Some(id.clone());
        self.show_season_episodes = self.show_season_source_episodes();
        let Some(o) = self.open.last() else { return };
        if !o.card.show { return; }
        let Some(tmdb) = o.card.tmdb else { return };
        let season = self.show_sources_season;
        self.show_season_sizes_loading = true;
        self.show_season_gen += 1;
        self.show_season_sizes_gen += 1;
        let base = format!("/api/show-season-sources/{tmdb}/{season}");
        let path = format!("{base}?source={}&sizes=1", enc(&id));
        self.show_season_target = Some(base);
        self.show_season_sizes_target = Some(path.clone());
        let generation = self.show_season_sizes_gen;
        let asked = path.clone();
        net::get(&self.handle, &path, move |s: &mut State, r: Result<model::ShowSeasonSources, String>, _| {
            if generation != s.show_season_sizes_gen || s.show_season_sizes_target.as_deref() != Some(asked.as_str()) || !s.show_season_download_open { return; }
            s.show_season_sizes_loading = false;
            let Ok(list) = r else { return };
            s.show_season_sources = Some(list);
            let available = s.show_season_source_episodes();
            s.show_season_episodes.retain(|e| available.contains(e));
            if s.show_season_episodes.is_empty() { s.show_season_episodes = available; }
        });
    }

    /// Toggles one episode in the batch selection.
    pub fn toggle_show_season_episode(&mut self, episode: i64) {
        if let Some(pos) = self.show_season_episodes.iter().position(|&e| e == episode) {
            self.show_season_episodes.remove(pos);
        } else {
            self.show_season_episodes.push(episode);
            self.show_season_episodes.sort_unstable();
        }
    }

    /// Selects every episode the currently selected season source has.
    pub fn select_all_show_season_episodes(&mut self) {
        self.show_season_episodes = self.show_season_source_episodes();
    }

    /// Queues the selected source's files for the selected episodes (/api/save-batch). Files whose
    /// media key is already a finished copy in core are skipped (core also dedups); the note
    /// summarises the outcome. The downloads list refreshes either way.
    pub fn download_show_season(&mut self) {
        let nothing = |s: &mut State| s.show_season_note = Some(crate::t!("Nothing selected").into());
        let Some(o) = self.open.last() else { return nothing(self) };
        if !o.card.show { return nothing(self); }
        let Some(tmdb) = o.card.tmdb else { return nothing(self) };
        let season = self.show_sources_season;
        let (Some(source), Some(list)) = (self.show_season_source.clone(), self.show_season_sources.clone()) else { return nothing(self) };
        let Some(src) = list.sources.iter().find(|x| x.id == source).cloned() else { return nothing(self) };
        let mut items: Vec<serde_json::Value> = Vec::new();
        let mut skipped_done = 0usize;
        let there = self.saves_to_server("");
        for file in src.files.iter().filter(|f| f.downloadable && self.show_season_episodes.contains(&f.episode)) {
            if self.saves_at(there).iter().any(|d| d.state == "done" && d.missing.is_none() && d.source_key.as_deref() == Some(file.key.as_str())) {
                skipped_done += 1;
                continue;
            }
            let title = list.episodes.iter().find(|e| e.episode == file.episode).and_then(|e| e.name.clone()).or_else(|| file.name.clone());
            let mut item = serde_json::json!({ "key": file.key, "tmdb": tmdb, "show": true, "season": season, "episode": file.episode, "version": src.version, "by": self.asked_by() });
            if let Some(title) = title { item["episodeTitle"] = title.into(); }
            items.push(item);
        }
        if items.is_empty() {
            self.show_season_note = Some(if skipped_done > 0 { crate::t!("Already downloaded") } else { crate::t!("Nothing selected") }.into());
            return;
        }
        let sent = items.len();
        let (body, place) = self.save_body(serde_json::json!({ "items": items }), "");
        net::post_then(&self.handle, "/api/save-batch", body, move |s: &mut State, r, _| {
haptics::answered(&r);
            s.show_season_note = Some(s.saved(&r, &place, Some(sent)));
            s.load_downloads();
        });
    }

    /// Closes the per-season picker and invalidates its in-flight answers, keeping the show
    /// overview open underneath (so closing the picker returns to it).
    pub fn close_season_download(&mut self) {
        self.show_season_download_open = false;
        self.show_season_sizes_loading = false;
        self.show_season_note = None;
        self.show_quick_note = None;
        self.show_season_gen += 1;
        self.show_season_sizes_gen += 1;
        self.show_season_target = None;
        self.show_season_sizes_target = None;
    }

    /// Closes both player popovers and forgets their lists, filters and any pending fallback,
    /// invalidating in-flight Sources/Episodes answers. Called wherever playback moves on
    /// (play/stop/next/finish — switch_source/switch_episode reach it through play()).
    fn reset_player_popovers(&mut self) {
        self.player_sources = false;
        self.player_episodes = false;
        self.player_title = None;
        self.player_episode_season = None;
        self.sources = None;
        self.sources_target = None;
        self.sources_gen += 1;
        self.episodes_gen += 1;
        self.source_filter = 0;
        self.source_expanded = None;
        self.source_copies = None;
        self.source_note = None;
        self.fallback_pending = false;
        self.fallback_for = None;
    }

    /// Opens the player's episode selector (shows with a known title only) and fetches its episodes.
    pub fn open_player_episodes(&mut self) {
        let Some(p) = &self.play else { return };
        let Some(tmdb) = p.item.tmdb.filter(|_| p.item.show) else { return };
        self.player_episodes = true;
        self.player_episode_season = p.item.season;
        self.player_title = None;
        self.episodes_gen += 1;
        let generation = self.episodes_gen;
        let path = format!("/api/title/show/{tmdb}?{}", self.source_query());
        net::get(&self.handle, &path, move |s: &mut State, r: Result<model::TitlePage, String>, tx| {
            // Stale: popover closed/retargeted, or playback moved to another show/title.
            if generation != s.episodes_gen || !s.player_episodes { return; }
            if !s.play.as_ref().is_some_and(|p| p.item.tmdb == Some(tmdb) && p.item.show) { return; }
            let keyboard = ui::tv_layout() || tx.focus_visible();
            match r {
                Ok(page) => s.take_player_title(page, keyboard, tx),
                Err(_) => {
                    if keyboard { tx.focus_when_shown("close-episodes", true); }
                }
            }
        });
    }

    /// The player's episodes are there. A remote or keyboard lands on the playing one's row, else the first of the season shown.
    fn take_player_title(&mut self, page: model::TitlePage, keyboard: bool, tx: &mut Tx) {
        crate::ui::live::remember_title_page(&page);
        let current = self.play.as_ref().and_then(|p| p.item.season.zip(p.item.episode));
        let merged = page.merged();
        let target = current.filter(|se| merged.iter().any(|(e, _)| (e.season, e.episode) == *se)).or_else(|| {
            let season = self.player_episode_season.or_else(|| current.map(|c| c.0)).or_else(|| merged.first().map(|(e, _)| e.season))?;
            merged.iter().find(|(e, _)| e.season == season).map(|(e, _)| (e.season, e.episode))
        });
        self.player_title = Some(page);
        if keyboard {
            match target {
                Some((season, episode)) => {
                    let row = format!("ep-{season}-{episode}");
                    tx.scroll_into_view_in("episode-list", row.clone());
                    tx.focus_when_shown(row, true);
                }
                None => tx.focus_when_shown("close-episodes", true),
            }
        }
    }

    /// Switches playback to another episode of the show (its own saved position, queue rebuilt).
    pub fn switch_episode(&mut self, item: Playing, queue: Vec<Playing>) {
        let Some(mut old) = self.play.take() else { return };
        save_position(&self.handle, &mut old, true);
        #[cfg(engine)]
        flush_tap(&mut old);
        if let Some(pl) = &old.player { pl.pause(); }
        self.player_episodes = false;
        self.play(item, queue);
    }

    /// Starts the busy-error auto-fallback fetch (poll calls this when fallback was requested).
    fn start_fallback(&mut self) {
        if self.fallback_pending { return; }
        let Some(p) = &self.play else { return };
        let Some(tmdb) = p.item.tmdb else { return };
        self.fallback_pending = true;
        self.fallback_for = Some(p.item.media_key.clone());
        let path = self.sources_path(tmdb, p.item.show, p.item.season.zip(p.item.episode));
        self.sources_gen += 1;
        self.sources_target = Some(path.clone());
        self.fetch_sources(&path, false);
    }

    /// The sources path for a title identity (the title page sheet and the player popover share it).
    fn sources_path(&self, tmdb: i64, show: bool, episode: Option<(i64, i64)>) -> String {
        let mut path = format!("/api/sources/{}/{tmdb}?{}", if show { "show" } else { "movie" }, self.source_query());
        if let Some((se, ep)) = episode { path.push_str(&format!("&s={se}&e={ep}")); }
        path
    }

    /// Opens the player's Sources popover for what's playing (VOD with a known title only).
    pub fn open_player_sources(&mut self) {
        let Some(p) = &self.play else { return };
        let Some(tmdb) = p.item.tmdb else { return };
        let (show, ep) = (p.item.show, p.item.season.zip(p.item.episode));
        self.player_sources = true;
        self.sources = None;
        self.sources_gen += 1;
        self.source_filter = 0;
        self.source_expanded = None;
        self.source_copies = None;
        self.source_note = None;
        let path = self.sources_path(tmdb, show, ep);
        self.sources_target = Some(path.clone());
        // Done copies live only in /api/downloads (the sheet's saving list drops them), so ask for them too.
        self.load_downloads();
        self.fetch_sources(&path, false);
        self.fetch_sources(&path, true);
    }

    /// An episode that came from another device came alone: the ones after it follow here too.
    pub(crate) fn queue_what_follows(&mut self) {
        let Some(p) = self.play.as_ref().filter(|p| p.item.show && p.queue.is_empty()) else { return };
        let (Some(tmdb), Some(at)) = (p.item.tmdb, p.item.season.zip(p.item.episode)) else { return };
        let key = p.item.media_key.clone();
        net::get(&self.handle, &format!("/api/title/show/{tmdb}?{}", self.source_query()), move |s: &mut State, r: Result<model::TitlePage, String>, _| {
            let (Ok(page), Some(p)) = (r, s.play.as_mut().filter(|p| p.item.media_key == key && p.queue.is_empty())) else { return };
            p.queue = ui::queue_after(&page, &page.card, at, &key);
            if p.item.subtitle.is_none() { p.item.subtitle = Some(page.card.title.clone()).filter(|t| !t.is_empty()); }
        });
    }

    /// Switches playback to another source of the same title, at the current checkpoint.
    pub fn switch_source(&mut self, mut item: Playing) {
        let Some(mut old) = self.play.take() else { return };
        update_checkpoint(&mut old);
        let at_ms = (old.checkpoint * 1000.0) as i64;
        let mut tried = std::mem::take(&mut old.tried_sources);
        // One that played well isn't barred: it's what there is to go back to when the new one can't be had.
        let good = old.opened && old.error.is_none() && old.waits.is_none();
        let back = if good { tried.retain(|k| *k != old.item.media_key); Some(old.item.media_key.clone()) } else { tried.push(old.item.media_key.clone()); old.back_to.take() };
        save_position(&self.handle, &mut old, true);
        #[cfg(engine)]
        flush_tap(&mut old);
        if let Some(pl) = &old.player { pl.pause(); }
        let queue = old.queue.clone();
        self.player_sources = false;
        item.start = Some(at_ms);
        item.tmdb = item.tmdb.or(old.item.tmdb);
        item.show = old.item.show;
        item.season = item.season.or(old.item.season);
        item.episode = item.episode.or(old.item.episode);
        if item.title.is_empty() { item.title = old.item.title.clone(); }
        if item.subtitle.is_none() { item.subtitle = old.item.subtitle.clone(); }
        item.next = queue.clone();
        self.play(item, queue);
        if let Some(p) = &mut self.play { (p.tried_sources, p.back_to) = (tried, back); }
        // No open delay needed here: the new backend's open thread waits for the old backend's
        // jp_close (provider slot released) before connecting — see StreamLease in video.rs.
    }

    /// The screen stays on while something plays, or is about to: not while it is paused.
    fn keep_awake(&mut self, now: f64, tx: &mut Tx) {
        let on = self.play.as_ref().is_some_and(|p| match &p.waits { Some(w) => now - w.since < 900.0, None => p.error.is_none() && (p.playing() || p.loading() || p.stalled()) });
        if self.awake == on { return; }
        self.awake = on;
        #[cfg(target_os = "android")]
        { let _ = tx; android::keep_awake(on); }
        #[cfg(not(target_os = "android"))]
        tx.set_keep_awake(on);
    }

    /// After a busy exhaustion fetched the sources: switch to the best untried non-torrent copy.
    /// Only for the exact play that asked (its media key); the pending state is cleared on
    /// every path out, so a failed or stale fallback never lingers into the next play.
    fn try_fallback_switch(&mut self, tx: &mut Tx) {
        let Some(p) = &self.play else { self.fallback_pending = false; self.fallback_for = None; return };
        if self.fallback_for.as_deref() != Some(p.item.media_key.as_str()) {
            self.fallback_pending = false;
            self.fallback_for = None;
            return;
        }
        self.fallback_pending = false;
        self.fallback_for = None;
        if p.error.is_none() && p.waits.is_none() || p.item.tmdb.is_none() { return; }
        let Some((_, list)) = &self.sources else { return };
        let current = p.item.media_key.clone();
        // A playlist without a free stream has none for its other copies either.
        let playlist = |key: &str| key.split_once('|').filter(|(kind, _)| matches!(*kind, "movie" | "ep")).and_then(|(_, rest)| rest.split('|').next()).map(str::to_owned);
        let taken = playlist(&current).filter(|_| p.waits.as_ref().is_some_and(|w| !w.same_playlist_may_work()));
        let tried: Vec<String> = p.tried_sources.clone();
        // The copy they came from first, then the best of the others.
        let back = p.back_to.as_deref();
        let other = |x: &&model::Source| x.key != current && x.origin != "torrent" && !tried.contains(&x.key) && (taken.is_none() || playlist(&x.key) != taken)
            // Core has been through the add-ons' copies already, and never has one fetched unasked.
            && !(x.origin == "addon" && (current.starts_with("add|") || x.waiting || x.did.as_deref().is_some_and(|d| d != "played")));
        let Some(src) = list.sources.iter().find(|x| Some(x.key.as_str()) == back && other(x)).or_else(|| list.sources.iter().find(other)) else { return };
        // The provider won't give its stream: which copy it is to be instead is for whoever watches to say. This one is
        // asked for all the while.
        if p.waits.is_some() {
            let row = format!("play-{}", src.key);
            if let Some(p) = &mut self.play { p.offered = true; }
            self.source_note = Some(crate::t!("inuse.pick").into());
            if !self.player_sources {
                self.player_sources = true;
                self.load_downloads();
                if ui::tv_layout() || tx.focus_visible() { tx.focus_when_shown(row, true); }
                if let Some(path) = self.sources_target.clone() { self.fetch_sources(&path, true); }
            }
            return;
        }
        let item = Playing { media_key: src.key.clone(), title: p.item.title.clone(), subtitle: p.item.subtitle.clone(),
            tmdb: p.item.tmdb, show: p.item.show, season: p.item.season, episode: p.item.episode, ..Default::default() };
        eprintln!("jasktv: provider busy on {current}; falling back to {}", src.key);
        self.switch_source(item);
    }

    /// Fills missing title identity on the item about to play and its queue. Core's
    /// continuation plays carry only a media key, a "S{s} E{n} · {name}" title and the show
    /// name as subtitle; the head item is usually stamped by the UI from its Watching row,
    /// but queued episodes behind it (and the resume-on-start path, which stamps nothing)
    /// were not — so the next episode arrived at the player with no tmdb/season/episode and
    /// its Sources/Episodes popovers and busy-fallback couldn't work. Anchors, in order:
    /// a Watching row (or the open title's continuation) whose play list contains this media
    /// key; the head item's own identity inherited by the queue; an "S# E#" title prefix.
    /// Only missing fields are filled — anything core/UI already stamped wins.
    fn stamp_play_identity(&self, item: &mut Playing, queue: &mut Vec<Playing>) {
        fn anchor<'a>(mut rows: impl Iterator<Item = &'a Watching>, key: &str) -> Option<(Option<i64>, bool, Option<(i64, i64)>)> {
            rows.find_map(|w| {
                if w.play.as_ref().is_some_and(|p| p.media_key == key) {
                    Some((w.card.tmdb, w.card.show, w.season.zip(w.episode)))
                } else if w.play.as_ref().is_some_and(|p| p.next.iter().any(|n| n.media_key == key)) {
                    Some((w.card.tmdb, w.card.show, None))
                } else { None }
            })
        }
        let anchor_for = |it: &Playing| -> Option<(Option<i64>, bool, Option<(i64, i64)>)> {
            anchor(self.watching.iter(), &it.media_key)
                .or_else(|| self.open.last().and_then(|o| o.page.as_ref()).and_then(|pg| pg.continuation.as_ref())
                    .and_then(|w| anchor(std::iter::once(w), &it.media_key)))
                .or_else(|| {
                    // By show name: the subtitle is the series title core put there.
                    let sub = it.subtitle.as_deref().filter(|s| !s.is_empty())?;
                    self.watching.iter().find(|w| w.card.show && (w.name == sub || w.card.title == sub))
                        .map(|w| (w.card.tmdb, true, None))
                })
        };
        let mut stamp = |it: &mut Playing, inherit: &Playing| {
            if let Some((tmdb, show, ep)) = anchor_for(it) {
                if it.tmdb.is_none() { it.tmdb = tmdb; }
                if show { it.show = true; }
                if it.season.is_none() && it.episode.is_none() {
                    if let Some((s, e)) = ep { it.season = Some(s); it.episode = Some(e); }
                }
            }
            if it.tmdb.is_none() { it.tmdb = inherit.tmdb; }
            if inherit.show { it.show = true; }
            if it.subtitle.is_none() { it.subtitle = inherit.subtitle.clone(); }
            if (it.season.is_none() || it.episode.is_none()) {
                if let Some((s, e)) = parse_episode_label(&it.title) {
                    if it.season.is_none() { it.season = Some(s); }
                    if it.episode.is_none() { it.episode = Some(e); }
                }
            }
        };
        let blank = Playing::default();
        stamp(item, &blank);
        for q in queue.iter_mut() { stamp(q, item); }
    }

    /// The player state for one opened stream, shared by the single player and a Multiview pane's first Play.
    #[cfg(engine)]
    fn make_play(&self, item: Playing, queue: Vec<Playing>, video: Box<dyn backend::Backend>, start: f64, take: bool) -> Play {
        Play {
            player: None, previous: None, opened: false, in_use: in_use::InUse::new(take), waits: None, refused_at: 0.0, stuck_at: None, has_played: false, unplayable: false, item, queue, offset: start, duration: 0.0,
            pressed: net::wall_ms(), saved_at: self.clock, checkpoint: start, last_saved: None, was_playing: false,
            tap_gen: u32::MAX, tap_pts: -1.0, tap_from: 0, head_buf: SampleBuf::default(), head_from: 0.0, head32_from: 0.0, head_done: start >= 30.0, head_uploaded: false, head_sent: 0,
            tail_buf: SampleBuf::default(), tail_sent: 0, tail_from: 0.0, tail32_from: 0.0, tail_active: false, tail_done: false, skips_checked_at: 0.0, intro_provisional: false, credits_provisional: false,
            tap32_from: 0, head32_buf: SampleBuf::default(), tail32_buf: SampleBuf::default(), pcm_head_done: start >= 30.0, pcm_head_uploaded: false, pcm_tail_done: false, pcm_head_sent: 0, pcm_tail_sent: 0,
            intro_ref: std::sync::Arc::from(Vec::<u32>::new()), credits_ref: std::sync::Arc::from(Vec::<u32>::new()),
            #[cfg(engine)]
            head_match: LiveMatcher::default(),
            #[cfg(engine)]
            tail_match: LiveMatcher::default(),
            #[cfg(engine)]
            recovery_tries: 0,
            #[cfg(engine)]
            recovered_at: 0.0,
            #[cfg(engine)]
            pause_after_recovery: false,
            shown_until: self.clock + 3.0, controls_pinned: false, tv_controls_hidden: false, scrub: None, hover_at: None, error: None, retry_requested: false, retry_at: 0.0,
            volume: self.prefs.volume, muted: false, fill: self.prefs.fill, fill_auto: !self.prefs.fill && !self.prefs.fill_chosen, drawn_filled: Default::default(), told_filled: None, player_menu: None, stats_open: false, player_more: false, streams_open: false, stream_noted: false, nothing: "", kept_at: 0.0, stops: 0, was_stalled: false, lead: f64::NEG_INFINITY, stream: StreamStats::default(), was_shown: true, drawn: None, skip_shown: false,
            #[cfg(engine)]
            drawn_subtitle: Default::default(),
            subtitle_clear: Default::default(),
            found: Default::default(),
            #[cfg(engine)]
            video: Some(video),
            #[cfg(engine)]
            busy_tries: 0,
            tried_sources: vec![], back_to: None, offered: false, fallback_requested: false,
            copy: None, note: None, finding: false, copy_tries: 0, copy_asked: false, copy_played: false,
            slow_seen: false, slow_line: None,
        }
    }

    pub fn play(&mut self, mut item: Playing, mut queue: Vec<Playing>) {
        // The new Play starts from `prefs.volume`: persist a pending change first or it snaps back.
        self.flush_volume();
        #[cfg(linked)]
        devices::playback_changed(self);
        if self.play.is_none() { self.live.played_from = self.last_focus_key.clone(); }
        #[cfg(engine)]
        {
            self.drop_multiview();
            self.mv_play_lane = 0;
        }
        if let Some(mut old) = self.play.take() {
            save_position(&self.handle, &mut old, true);
            #[cfg(engine)]
            flush_tap(&mut old);
            if let Some(player) = old.player { player.pause(); }
        }
        // What a game's card was previewing carries on as this, or stops before this asks for its connection.
        #[cfg(engine)]
        let previewed = self.live.take_preview(&item.media_key);
        self.reset_player_popovers();
        self.slow_sources_asked = None;
        // Playback replaces the browsing UI: no downloads popover or show overview left open over it.
        self.downloads_open = false;
        self.menu = None;
        // Keep `focus_back` when a title/collection underneath captured an originating card
        // (`open_card`/`open_personal_collection`): player exit lands on the title's Play
        // button, and the eventual Back must still return to that card instead of the
        // dest nav fallback. With nothing underneath it can only be stale — clear it.
        if self.open.is_empty() && self.personal_collection.is_none() { self.focus_back = None; }
        self.dismiss_show_sources();
        // No browsing hold/context/growth state may leak into the player (or fire on return):
        // a stale pointer hold arm would otherwise open a context menu after stop.
        self.tv_context = None;
        self.tv_context_restore = None;
        self.tv_focus_ctx = None;
        self.cancel_tv_holds();
        self.clear_card_grow();
        self.pin_entry = None;
        self.play_focus_pending = true;
        self.images.on_route_change();
        self.stamp_play_identity(&mut item, &mut queue);
        let start = item.start.filter(|ms| *ms > 5_000).map(|ms| ms as f64 / 1000.0).unwrap_or(0.0);
        #[cfg(engine)]
        let carried = previewed.is_some();
        // Asked for all the same, a stream the other device has only just let go of was shown as still in use there.
        let take = self.devices.taking.take().is_some_and(|key| key == item.media_key);
        #[cfg(engine)]
        let video = previewed.unwrap_or_else(|| {
            #[cfg(test)]
            if let Some(b) = TEST_BACKENDS.with(|q| q.borrow_mut().pop_front()) { return b; }
            let address = item.room_media.clone().unwrap_or_else(|| play_address(&item.media_key, take, false));
            backend::open(address, start, self.waker.clone(), self.prefs.clone(), std::time::Duration::ZERO)
        });
        #[cfg(engine)]
        {
            let play = self.make_play(item, queue, video, start, take);
            self.play = Some(play);
        }
        #[cfg(not(engine))]
        {
        self.play = Some(Play {
            player: None, previous: None, opened: false, in_use: in_use::InUse::new(take), waits: None, refused_at: 0.0, stuck_at: None, has_played: false, unplayable: false, item, queue, offset: start, duration: 0.0,
            pressed: net::wall_ms(), saved_at: self.clock, checkpoint: start, last_saved: None, was_playing: false,
            tap_gen: u32::MAX, tap_pts: -1.0, tap_from: 0, head_buf: SampleBuf::default(), head_from: 0.0, head32_from: 0.0, head_done: start >= 30.0, head_uploaded: false, head_sent: 0,
            tail_buf: SampleBuf::default(), tail_sent: 0, tail_from: 0.0, tail32_from: 0.0, tail_active: false, tail_done: false, skips_checked_at: 0.0, intro_provisional: false, credits_provisional: false,
            tap32_from: 0, head32_buf: SampleBuf::default(), tail32_buf: SampleBuf::default(), pcm_head_done: start >= 30.0, pcm_head_uploaded: false, pcm_tail_done: false, pcm_head_sent: 0, pcm_tail_sent: 0,
            intro_ref: std::sync::Arc::from(Vec::<u32>::new()), credits_ref: std::sync::Arc::from(Vec::<u32>::new()),
            #[cfg(engine)]
            head_match: LiveMatcher::default(),
            #[cfg(engine)]
            tail_match: LiveMatcher::default(),
            #[cfg(engine)]
            recovery_tries: 0,
            #[cfg(engine)]
            recovered_at: 0.0,
            #[cfg(engine)]
            pause_after_recovery: false,
            shown_until: self.clock + 3.0, controls_pinned: false, tv_controls_hidden: false, scrub: None, hover_at: None, error: None, retry_requested: false, retry_at: 0.0,
            volume: self.prefs.volume, muted: false, fill: self.prefs.fill, fill_auto: !self.prefs.fill && !self.prefs.fill_chosen, drawn_filled: Default::default(), told_filled: None, player_menu: None, stats_open: false, player_more: false, streams_open: false, stream_noted: false, nothing: "", kept_at: 0.0, stops: 0, was_stalled: false, lead: f64::NEG_INFINITY, stream: StreamStats::default(), was_shown: true, drawn: None, skip_shown: false,
            #[cfg(engine)]
            drawn_subtitle: Default::default(),
            subtitle_clear: Default::default(),
            found: Default::default(),
            #[cfg(engine)]
            video: Some(video),
            #[cfg(engine)]
            busy_tries: 0,
            tried_sources: vec![], back_to: None, offered: false, fallback_requested: false,
            copy: None, note: None, finding: false, copy_tries: 0, copy_asked: false, copy_played: false,
            slow_seen: false, slow_line: None,
        });
        }
        // An embedded track starting with the film must use the saved look and timing from its first line,
        // not the engine's defaults until the next poll.
        self.prime_subtitles();
        // A volume persisted by a boost-capable engine (or an older build) must not
        // sit above this backend's ceiling: Android ExoPlayer clamps at 1.0, so clamp
        // here and let poll's coalesced save persist the clamped value.
        #[cfg(engine)]
        if let Some(p) = &mut self.play {
            let max = p.volume_max();
            p.volume = p.volume.clamp(0.0, max);
            if carried { p.apply_volume(); }
        }
        #[cfg(engine)]
        if !carried && !self.play.as_ref().is_some_and(|p| p.item.media_key.starts_with("rec|")) { self.ask_who_plays(); }
        #[cfg(not(engine))]
        if !cfg!(all(target_arch = "wasm32", feature = "demo")) && self.play.as_ref().is_some_and(Play::is_live) {
            let p = self.play.as_mut().unwrap();
            let url = match p.item.media_key.strip_prefix("rec|") { Some(job) => recording_route(job), None => net::url(&format!("/api/direct?k={}", enc(&p.item.media_key))) };
            let player = Player::url(url);
            if let Some(w) = self.waker.clone() { player.set_waker(w); }
            player.play();
            p.player = Some(player);
        } else { self.fall_back(start); }
    }

    /// This copy of an add-on's film won't do: core remembers that and has the next one opened, from where this one was.
    pub fn another_copy(&mut self, why: &'static str) {
        #[cfg(engine)]
        if self.multiview.is_some() { return; }
        let Some(p) = self.play.as_mut().filter(|p| p.from_addon() && !p.finding) else { return };
        let by_hand = why == "user";
        p.copy_tries = if by_hand { 0 } else { p.copy_tries + 1 };
        p.error = None;
        p.retry_at = 0.0;
        p.opened = false;
        p.offset = p.checkpoint;
        (p.copy, p.note, p.copy_asked, p.copy_played) = (None, None, false, false);
        #[cfg(engine)]
        { flush_tap(p); reset_tap(p); p.video = None; }
        p.close_panels();
        if p.copy_tries > MOST_COPIES {
            p.copy_tries = 0;
            p.error = Some(crate::t!("None of the copies tried would play.").into());
            return;
        }
        p.finding = true;
        let key = p.item.media_key.clone();
        if by_hand { self.player_sources = false; }
        let body = serde_json::json!({ "k": key, "why": why }).to_string();
        net::post_then(&self.handle, "/api/addons/next", body, move |s, r, tx| {
            let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key && p.finding) else { return };
            p.finding = false;
            if r.as_ref().is_ok_and(|v| v["again"] == true) {
                s.retry_playback();
            } else {
                let words = r.ok().and_then(|v| v["error"].as_str().map(str::to_string));
                p.error = Some(words.unwrap_or_else(|| crate::t!("Couldn’t look for another copy.").into()));
                // Another kind of source may have it.
                p.fallback_requested = p.item.tmdb.is_some();
                tx.focus_when_shown("retry-playback", true);
            }
            tx.wake_after(std::time::Duration::from_millis(16));
        });
    }

    pub fn retry_playback(&mut self) {
        #[cfg(engine)]
        if self.multiview.is_some() {
            let Some(id) = self.mv_bound.clone() else { return };
            let Some(p) = &self.play else { return };
            let live = p.is_live();
            let at = if live { 0.0 } else { p.checkpoint };
            let last_saved = self.mv_book.get(&id).and_then(|b| b.last_saved);
            self.mv_book.insert(id.clone(), PaneBook { saved_at: self.clock, last_saved, ..Default::default() });
            if self.reopen_pane(&id, at, std::time::Duration::ZERO, false) {
                if let Some(m) = &mut self.multiview { m.note = None; }
            }
            return;
        }
        let Some(p) = &mut self.play else { return };
        let at = if p.is_live() { 0.0 } else { p.checkpoint };
        p.error = None;
        p.in_use.again();
        p.opened = false;
        // What was found of a live stream was then.
        if p.is_live() { (p.stream_noted, p.nothing) = (false, ""); }
        p.offset = at;
        #[cfg(engine)]
        {
            p.recovery_tries = 0;
            p.busy_tries = 0;
            p.pause_after_recovery = false;
            // The new backend starts its tap generation at 0 again: flush what the old one
            // captured and reset, so its generation can't collide with the old one's.
            flush_tap(p);
            reset_tap(p);
            self.mv_play_lane = 0;
            let recording = p.item.media_key.starts_with("rec|");
            p.video = Some(backend::open(play_play_address(p), at,
                self.waker.clone(), self.prefs.clone(), std::time::Duration::ZERO));
            p.apply_volume();
            if !recording { self.ask_who_plays(); }
            self.prime_subtitles();
        }
        #[cfg(not(engine))]
        self.fall_back(at);
    }

    fn fall_back(&mut self, at: f64) {
        let Some(p) = &mut self.play else { return };
        // The website's app has the one film.
        #[cfg(all(target_arch = "wasm32", feature = "demo"))]
        if !demo::has(&p.item.media_key) { p.error = Some(crate::t!("Only Charge plays in this preview.").into()); return; }
        #[cfg(engine)]
        { flush_tap(p); reset_tap(p); p.video = None; }
        p.close_panels();
        let key = p.item.media_key.clone();
        // play=1: this is the player asking, so it gets the playlist's one stream.
        net::get(&self.handle, &format!("/api/probe?k={}&play=1", enc(&key)), move |s: &mut State, r: Result<Probe, String>, _| {
            let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key) else { return };
            match r {
                Ok(probe) => {
                    p.duration = probe.duration;
                    s.seek_to(at);
                }
                Err(_) => p.error = Some(crate::t!("The server couldn't open this.").into()),
            }
        });
    }

    pub fn seek_to(&mut self, at: f64) {
        let waker = self.waker.clone();
        #[cfg(all(not(all(target_arch = "wasm32", feature = "demo")), engine))]
        let beside = self.multiview.is_some();
        #[cfg(all(not(all(target_arch = "wasm32", feature = "demo")), not(engine)))]
        let beside = false;
        // The position this seek lands on, told to an open room once the player's borrow is done.
        let told = {
            let Some(p) = &mut self.play else { return };
            if p.is_live() {
                let Some((from, edge)) = p.live_span(self.clock) else { return };
                let target = if at > edge - 3.0 { edge } else { at.max(from) };
                #[cfg(engine)]
                if let Some(v) = &p.video { v.seek(target); }
                #[cfg(all(test, not(engine)))]
                { p.offset = target; }
                let _ = (from, edge);
                p.shown_until = self.clock + 3.0;
                target
            } else {
                let mut at = if p.duration > 0.0 { at.clamp(0.0, (p.duration - 2.0).max(0.0)) } else { at.max(0.0) };
                // Flush the segment being left now, not only when poll notices the new tap generation:
                // a stop/switch before that poll must not lose (or mix) the pre-seek audio. Enqueue
                // only — the generation branch decides the next segment's capture from here.
                #[cfg(engine)]
                enqueue_tap_segments(p, true);
                #[cfg(engine)]
                let done_video = if let Some(v) = &p.video { v.seek(at); true } else { false };
                #[cfg(not(engine))]
                let done_video = false;
                if !done_video {
                    if let Some(old) = p.player.take() {
                        old.pause();
                        if matches!(old.state(), rune::PlayerState::Playing | rune::PlayerState::Ready) {
                            p.previous = Some(old);
                            p.opened = true;
                        }
                    }
                    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
                    let (player, shifted) = { let player = Player::url(demo::clip()); let into = demo::into_clip(at); player.seek(into); (player, at - into) };
                    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
                    { at = shifted; }
                    #[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
                    let player = Player::url(stream_address(&p.item.media_key, at, beside));
                    if let Some(w) = waker { player.set_waker(w); }
                    player.set_volume(p.volume);
                    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
                    { p.muted |= demo::quiet(); }
                    player.set_muted(p.muted);
                    player.play();
                    p.player = Some(player);
                    p.offset = at;
                    p.error = None;
                }
                at
            }
        };
        rooms::player_seek(self, told);
    }

    /// Plays or pauses the player the person asked for, then tells an open room what the player now does.
    pub(crate) fn toggle_player(&mut self) {
        let Some(p) = &mut self.play else { return; };
        p.toggle();
        rooms::player_moved(self);
    }

    /// Two quick taps on a phone's picture, `across` of the way over it: ten seconds back at the left, on at the right, and
    /// nothing in the middle. The bar shows for a moment to say where that is; each tap turned the controls on or off.
    pub(crate) fn tapped_twice(&mut self, across: f32) {
        let step = if across < 0.35 { -10.0 } else if across > 0.65 { 10.0 } else { return };
        let Some(p) = &mut self.play else { return };
        if p.is_live() && p.live_span(self.clock).is_none() { return; }
        p.tv_controls_hidden = false;
        let to = p.time() + step;
        haptics::say(Feel::Press);
        self.seek_to(to);
        if let Some(p) = &mut self.play { p.shown_until = self.clock + 1.5; }
    }

    /// To what is being sent now, and playing.
    pub fn go_live(&mut self) {
        if self.play.as_ref().is_some_and(Play::is_past) { return self.back_to_live(); }
        self.seek_to(f64::MAX);
        if self.play.as_ref().is_some_and(|p| !p.playing()) { self.toggle_player(); }
    }

    /// Writes a volume change poll has not persisted yet (the coalescing window), if any.
    fn flush_volume(&mut self) {
        if let Some(v) = self.play.as_ref().map(|p| p.volume).filter(|&v| v != self.prefs.volume) {
            self.prefs.volume = v;
            self.prefs.save();
            self.volume_saved_at = self.clock;
        }
    }

    pub fn set_full_screen(&mut self, on: bool, tx: &mut Tx) {
        // Out of the small player first: that is as full as it gets in one step.
        if on && self.small { return self.set_small(false, tx); }
        self.fullscreen = on;
        self.film_full = false;
        #[cfg(all(target_arch = "wasm32", feature = "demo"))]
        if demo::full_screen(on) { return; }
        tx.set_full_screen(on);
    }

    /// With the film over. A Mac's window that was in full screen before it stays there.
    fn leave_full_screen(&mut self, tx: &mut Tx) {
        if self.fullscreen && (self.film_full || !ui::mac()) { self.set_full_screen(false, tx); }
    }

    /// A Mac's buttons go once the pointer isn't at them, asked of the system. After opening they stay a moment, to be known of.
    #[cfg(target_os = "macos")]
    fn poll_mac_buttons(&mut self, now: f64, tx: &mut Tx) -> bool {
        const AT_FIRST: f64 = 4.0;
        const FADES: f64 = 0.3;
        let b = &mut self.mac_buttons;
        if !b.on && !b.fading { return false; }
        let first = *b.first.get_or_insert(now);
        let was = (b.on, b.fading);
        if b.asked { b.asked = false; mac::fade_buttons(true); }
        if b.on && now - first >= AT_FIRST && !mac::pointer_in(ui::mac_brand()) { (b.on, b.fading, b.at) = (false, true, now); mac::fade_buttons(false); }
        if b.fading && now - b.at >= FADES { b.fading = false; }
        if b.on || b.fading { tx.wake_after(std::time::Duration::from_millis(120)); }
        if was != (b.on, b.fading) { tx.animated(); return true; }
        false
    }

    /// A Mac's film opens in full screen, as they do there.
    fn mac_film(&mut self, tx: &mut Tx) -> bool {
        // By the window's green button too, which only the window knows of.
        #[cfg(target_os = "macos")]
        {
            let is = ui::window_full();
            if is != self.window_full { (self.window_full, self.fullscreen) = (is, is); if !is { self.film_full = false; } }
        }
        let on = self.play.is_some();
        if on == self.film_on { return false; }
        self.film_on = on;
        if !on || self.fullscreen { return false; }
        tx.instant();
        self.set_full_screen(true, tx);
        self.film_full = true;
        true
    }

    /// Leaves the player, and full screen with it: the window's frame (caption buttons, resize edges, snap) only
    /// comes back when Rune leaves full screen.
    pub fn stop(&mut self, tx: &mut Tx) {
        // Leaving the player leaves the room too, so its connection and seat end with the screen.
        rooms::close_for_exit(self, tx);
        self.stop_playing(tx);
    }

    /// Stops only this device's player, keeping an open room and its seat.
    pub(crate) fn stop_playing(&mut self, tx: &mut Tx) {
        // The sleep timer is for the evening, not the episode: the next one starting keeps it, leaving the player ends it.
        self.sleep = None;
        self.flush_volume();
        #[cfg(linked)]
        devices::playback_changed(self);
        self.images.on_route_change();
        self.reset_player_popovers();
        self.account_at = self.clock - 30.0;
        self.leave_full_screen(tx);
        #[cfg(engine)]
        {
            if self.multiview.is_some() {
                self.save_other_panes(true, self.clock);
                if self.play.is_none() {
                    let id = self.multiview.as_ref().and_then(|m| m.panes.get(m.chosen)).map(|p| p.id.clone());
                    if let Some(id) = id { self.save_pane_position(&id, true, true, self.clock); }
                }
            }
            self.drop_multiview();
        }
        let position = self.play.take().and_then(|mut p| {
            #[cfg(engine)]
            flush_tap(&mut p);
            let position = position_body(&mut p, true, true);
            if let Some(pl) = p.player { pl.pause(); }
            position
        });
        let card_key = self.open.last().filter(|o| o.person.is_none()).map(|o| o.card.key.clone());
        if let Some(body) = position {
            #[cfg(all(engine, test))]
            TEST_POSITIONS.with(|v| v.borrow_mut().push(body.clone()));
            net::post_then(&self.handle, "/api/position", body, move |s, _, _| s.refresh_continuation_for(card_key));
        } else { self.refresh_continuation_for(card_key); }
        self.focus_player_exit(tx);
        for i in 0..2 { if self.homes[i].is_some() { self.load_home(i, tx.clock()); } }
    }

    /// The remote Guide key: leave any playback (its position is saved by `stop`) for the Live
    /// guide page. The guide keeps its current group/filter; `select` polls it fresh.
    pub fn open_live_guide(&mut self, tx: &mut Tx) {
        if self.play.is_some() { self.stop(tx); }
        self.select(Dest::Live, tx);
        self.live_view(ui::live::View::Guide, tx);
    }

    fn refresh_continuation(&mut self) {
        let key = self.open.last().filter(|o| o.person.is_none()).map(|o| o.card.key.clone());
        self.refresh_continuation_for(key);
    }

    /// Refreshes the continuation for the title that was open when playback stopped
    /// (`card_key`, captured at stop/finish time). Guarded: the result applies only if that
    /// exact title is still the open one — a late answer for a previous visit must not touch
    /// the current page. The fetch is kicked via `title()`, whose callback fills matching
    /// open entries in place; the live `Open` is never replaced, so its sources sheet,
    /// season/downloaded-only selection, guide and focus state survive the refresh.
    fn refresh_continuation_for(&mut self, card_key: Option<String>) {
        self.titles.clear();
        if let Some(card) = self.open.last()
            .filter(|o| o.person.is_none() && card_key.as_deref().is_some_and(|k| k == o.card.key))
            .map(|o| o.card.clone())
        {
            let _ = self.title(card);
        }
        self.load_library();
    }

    pub fn finish_credits(&mut self, tx: &mut Tx) {
        #[cfg(engine)]
        if self.multiview.is_some() {
            if let Some(p) = &mut self.play { flush_tap(p); update_checkpoint(p); }
            let duration = self.play.as_ref().map_or(0.0, |p| p.duration);
            if duration <= 0.0 {
                if self.play.is_some() {
                    let n = self.multiview.as_ref().map_or(0, |m| m.chosen);
                    self.alongside_close(n, tx);
                } else {
                    self.drop_multiview();
                    self.focus_player_exit(tx);
                }
                return;
            }
            let body = {
                let p = self.play.as_ref().expect("a play");
                if let Some(pl) = &p.player { pl.pause(); }
                let d = (p.duration * 1000.0) as i64;
                serde_json::json!({ "key": p.item.media_key, "p": d, "d": d, "final": true }).to_string()
            };
            self.save_other_panes(true, self.clock);
            self.drop_multiview();
            self.play = None;
            self.images.on_route_change();
            self.reset_player_popovers();
            self.account_at = self.clock - 30.0;
            self.leave_full_screen(tx);
            #[cfg(linked)]
            devices::playback_changed(self);
            let card_key = self.open.last().filter(|o| o.person.is_none()).map(|o| o.card.key.clone());
            #[cfg(all(engine, test))]
            TEST_POSITIONS.with(|v| v.borrow_mut().push(body.clone()));
            net::post_then(&self.handle, "/api/position", body, move |s, _, _| s.refresh_continuation_for(card_key));
            self.focus_player_exit(tx);
            return;
        }
        if self.play.as_ref().is_some_and(|p| !p.queue.is_empty()) {
            self.next(tx);
            return;
        }
        #[cfg(engine)]
        if let Some(p) = &mut self.play { flush_tap(p); }
        let Some(p) = self.play.as_mut() else { return };
        update_checkpoint(p);
        if p.duration <= 0.0 { return; }
        // Save completion, then stop without a second save at the earlier credits position.
        let duration = (p.duration * 1000.0) as i64;
        let body = serde_json::json!({ "key": p.item.media_key, "p": duration, "d": duration, "final": true }).to_string();
        if let Some(player) = &p.player { player.pause(); }
        self.play = None;
        self.images.on_route_change();
        self.reset_player_popovers();
        self.account_at = self.clock - 30.0;
        self.leave_full_screen(tx);
        #[cfg(linked)]
        devices::playback_changed(self);
        let card_key = self.open.last().filter(|o| o.person.is_none()).map(|o| o.card.key.clone());
        net::post_then(&self.handle, "/api/position", body, move |s, _, _| s.refresh_continuation_for(card_key));
        self.focus_player_exit(tx);
    }

    pub fn next(&mut self, tx: &mut Tx) {
        if self.play.as_ref().is_some_and(|p| p.queue.is_empty()) { self.stop(tx); return; }
        let Some(mut p) = self.play.take() else { return };
        update_checkpoint(&mut p);
        #[cfg(engine)]
        flush_tap(&mut p);
        if p.duration > 0.0 && (p.checkpoint >= p.duration - 0.5 || p.in_credits(p.checkpoint)) {
            p.checkpoint = p.duration;
            net::post("/api/position", serde_json::json!({"key": p.item.media_key, "p": (p.duration * 1000.0) as i64,
                "d": (p.duration * 1000.0) as i64, "final": true}).to_string());
        } else { save_position(&self.handle, &mut p, true); }
        if let Some(pl) = &p.player { pl.pause(); }
        let mut queue = p.queue;
        let item = queue.remove(0);
        // play() resets the popovers, so the next episode never inherits this one's Sources/Episodes.
        self.play(item, queue);
    }
}

/// One stream sample: bitrate as bits read per second of video read (right even while the read-ahead is full and
/// reading pauses), download as bits per wall second, drops over the last 10 s. A torrent's figures win when known.
#[cfg(engine)]
fn sample(st: &mut StreamStats, r: backend::Reading, now: f64, duration: f64) {
    st.at = now;
    st.last = r;
    // Download rate over a minute of wall samples: bursty loaders (ExoPlayer's deep buffer
    // fetches in bursts separated by long idle drains) read 0 on a seconds-long window, which
    // the stats panel shows as "—". A decreasing counter (episode switch resets the exo byte
    // counter; seek back) restarts the window instead of poisoning it for a minute.
    let wall_bytes = r.network_bytes.unwrap_or(r.bytes);
    if let Some(&(_, prev)) = st.wall.back() { if wall_bytes < prev { st.wall.clear(); } }
    st.wall.push_back((now, wall_bytes)); while st.wall.len() > 60 { st.wall.pop_front(); }
    st.drops.push_back(r.dropped); while st.drops.len() > 11 { st.drops.pop_front(); }
    if let Some(&(b, t)) = st.media.back() { if r.read_to < t || r.read_to - t > 120.0 || r.bytes < b { st.media.clear(); } }
    if st.media.back().is_none_or(|&(_, t)| r.read_to > t) { st.media.push_back((r.bytes, r.read_to)); }
    while st.media.len() > 12 { st.media.pop_front(); }
    if let (Some(&(b0, t0)), Some(&(b1, t1))) = (st.media.front(), st.media.back()) {
        if t1 - t0 >= 1.0 { st.bitrate = ((b1 - b0).max(0) as f64 * 8.0 / (t1 - t0)) as f32; }
    }
    if let (Some(&(w0, b0)), Some(&(w1, b1))) = (st.wall.front(), st.wall.back()) {
        st.download = if w1 > w0 { ((b1 - b0).max(0) as f64 * 8.0 / (w1 - w0)) as f32 } else { 0.0 };
    }
    if let Some(t) = &st.torrent {
        if let Some(speed) = t.speed { st.download = (speed.max(0.0) * 8.0) as f32; }
        if let (Some(size), true) = (t.size, duration.is_finite() && duration > 0.0) {
            let expected = (size as f64 * 8.0 / duration) as f32;
            // The first seconds' read rate is a burst, not the film's: its size over its length is the bitrate.
            if expected.is_finite() && expected > 0.0 && (!st.bitrate.is_finite() || st.bitrate <= 0.0 || st.bitrate < expected * 0.25 || st.bitrate > expected * 4.0) {
                st.bitrate = expected;
            }
        }
    }
    if st.bitrate > 0.0 {
        st.history.push_back(st.bitrate); st.down_hist.push_back(st.download);
        while st.history.len() > 60 { st.history.pop_front(); st.down_hist.pop_front(); }
    }
    st.disk_hist.push_back(r.disk_ahead as f32); while st.disk_hist.len() > 60 { st.disk_hist.pop_front(); }
    st.recent_drops = st.drops.back().unwrap_or(&0) - st.drops.front().unwrap_or(&0);
}

/// Whether a live stream this long (seconds; 0: no length, as a broadcast has none) is a clip the provider plays while a
/// channel has nothing on: on 2026-12-26 a cricket match's was 15 s of black.
fn stand_in_clip(duration: f64) -> bool { duration > 0.5 && duration <= 120.0 }

/// What the player says when a live stream stays closed after it has played.
pub(crate) const BROADCAST_ENDED: &str = "The live broadcast ended.";

/// Language-free prefixes Android's player puts before its translated errors, so Rust can classify them without
/// reading words that change with the language. Matched by ExoHost.kt; stripped before people see them.
pub(crate) const NET_ERROR: &str = "NET: ";
pub(crate) const TIMEOUT_ERROR: &str = "TIMEOUT: ";
pub(crate) const DEVICE_ERROR: &str = "DEVICE: ";

/// The engine's error without those markers, for showing to people.
pub(crate) fn plain_why(why: &str) -> String {
    let mut text = why.to_owned();
    for marker in [NET_ERROR, TIMEOUT_ERROR, DEVICE_ERROR] { text = text.replace(marker, ""); }
    text
}

/// Whether what is being opened has: there is something to see. An engine that failed isn't loading either (ExoPlayer's
/// says so), and counting that as open kept a live stream that wouldn't play from ever giving way to the next.
#[cfg(any(engine, test))]
fn has_opened(loading: bool, failed: bool) -> bool { !loading && !failed }

/// What core found of a live stream it answered 404 for: `X-Why`, where the engine passes that on.
#[cfg(any(engine, test))]
fn core_found(why: &str) -> Option<&'static str> {
    why.contains("404").then(|| ["clip", "gone"].into_iter().find(|w| why.ends_with(&format!(": {w}"))).unwrap_or("nothing"))
}

/// Whether a failure is the provider having no stream free just now, which says nothing of what was asked for.
#[cfg(any(engine, test))]
fn too_busy(why: &str) -> bool { why.contains("5XX") || why.contains("429") }

/// Whether an engine error was a timed-out open: Android's marker, or an English engine's words.
#[cfg(any(engine, test))]
fn timed_out(why: &str) -> bool { why.contains(TIMEOUT_ERROR) || why.contains("timed out") }

/// Why a live stream is given up that had a picture and never played, or had played and stopped.
const NEVER_PLAYED: &str = "it never began";
const STOPPED_COMING: &str = "it stopped coming";

/// A failure reason kept in a player's error: our own words are translated, but Android's language-free prefixes
/// stay so `last_words` can still tell why it failed. `why_words` removes them where people read it.
fn kept_why(why: &str) -> String {
    match why {
        BROADCAST_ENDED => crate::t!("The live broadcast ended.").to_owned(),
        NEVER_PLAYED => crate::t!("it never began").to_owned(),
        STOPPED_COMING => crate::t!("it stopped coming").to_owned(),
        _ => why.to_owned(),
    }
}

/// A failure reason as people read it: our own markers are translated, engine text stays as it came without its
/// language-free Android prefixes.
fn why_words(why: &str) -> String { kept_why(&plain_why(why)) }

/// The player's "couldn't play this" line with its reason in the active language.
#[cfg(any(engine, test))]
fn cannot_play(why: &str) -> String { crate::tf!("app.couldntPlay", "why" => kept_why(why)) }

/// Sends a playback fault to core's shared fault list in fixed English, so every device reads one wording.
#[cfg(engine)]
fn report_fault(what: String) {
    #[cfg(test)]
    { TEST_FAULTS.with(|f| f.borrow_mut().push(what)); }
    #[cfg(not(test))]
    { jasktv_core::faults::note(&what); }
}

/// Whether a live stream failed by its own doing, to be tried after others next time. Not when the provider was busy, slow
/// or couldn't be reached: any other stream would have failed the same way.
#[cfg(any(engine, test))]
fn its_own_doing(why: &str) -> bool { !too_busy(why) && ["4XX", "HTTP 4", "401", "403", "404", "405", NEVER_PLAYED].iter().any(|w| why.contains(w)) }

/// A Mac's window buttons, which stand over the wordmark only now and then.
#[derive(Default)]
pub struct MacButtons {
    pub on: bool,
    /// Gone from the app's side, and still fading on the window's.
    pub fading: bool,
    /// They came just now, and are to fade in once the window has them.
    asked: bool,
    at: f64,
    first: Option<f64>,
}

impl MacButtons {
    pub fn show(&mut self, tx: &mut Tx) {
        if self.on { return; }
        (self.on, self.fading, self.asked) = (true, false, true);
        tx.animated();
        tx.wake_after(std::time::Duration::from_millis(20));
    }
}

/// How many of an add-on's copies are tried by themselves before it's left to the viewer. Core tries several for each.
const MOST_COPIES: u32 = 8;

/// `/api/addons/opened`.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct OpenedCopy { copy: Option<String>, note: Option<String> }

/// How long (s) a live stream may stand still before it is opened again, and one that never played before it is given up.
#[cfg(engine)]
const STUCK: f64 = 25.0;
#[cfg(engine)]
const NEVER_BEGAN: f64 = 6.0;

#[cfg(engine)]
impl State {
    /// The pane cap of the current session: 2 on a phone, 4 otherwise.
    fn mv_max_panes(&self) -> usize { if self.mv_max == 0 { multiview::max_panes(crate::ui::phone_layout()) } else { self.mv_max } }

    /// A fresh session id for this app process. No address, account or secret: core keys its claims by this string.
    fn next_mv_session() -> String {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("mv-{}-{n}", net::wall_ms())
    }

    /// The free lane among the pane slots (0..backend::LANES).
    fn free_lane(&self) -> u8 {
        (0..backend::LANES).find(|l| !self.mv_lanes.values().any(|x| x.lane == *l)).unwrap_or(backend::LANES - 1)
    }

    /// A new pane id not used by a live or pending pane.
    fn next_pane_id(&mut self) -> String {
        let used: Vec<String> = self.multiview.as_ref().map(|m| m.panes.iter().map(|p| p.id.clone()).collect()).unwrap_or_default();
        let pending: Vec<String> = self.mv_pending.iter().map(|p| p.id.clone()).collect();
        loop {
            let id = format!("p{}", self.mv_seq);
            self.mv_seq += 1;
            if !used.contains(&id) && !pending.contains(&id) { return id; }
        }
    }

    /// Opens one backend on `lane`; tests put their mock in front so no engine or network is touched.
    fn open_pane_lane(&self, lane: u8, url: String, start: f64, prefs: prefs::Prefs) -> Box<dyn backend::Backend> {
        #[cfg(test)]
        TEST_URLS.with(|v| v.borrow_mut().push((lane, url.clone())));
        #[cfg(test)]
        if let Some(b) = TEST_BACKENDS.with(|q| q.borrow_mut().pop_front()) {
            let _ = (lane, url, start, prefs);
            return b;
        }
        backend::open_lane(lane, url, start, self.waker.clone(), prefs, std::time::Duration::ZERO)
    }

    /// Asks core for the whole proposed set (playing panes plus pending ones) and opens only what is accepted.
    fn request_claim(&mut self, preserve_note: bool, tx: &mut Tx) {
        let Some(m) = &self.multiview else { return };
        let session = m.session.clone();
        let max = self.mv_max_panes();
        let chosen = m.panes.get(m.chosen).map(|p| p.id.clone());
        let running: Vec<multiview::Proposed> = m.panes.iter().map(|p| multiview::Proposed::new(p.id.clone(), p.item.clone())).collect();
        let mut proposed = running.clone();
        for p in &self.mv_pending {
            if !proposed.iter().any(|q| q.id == p.id) { proposed.push(p.clone()); }
        }
        let link = m.link.clone();
        #[cfg(test)]
        if let Some(reply) = TEST_CLAIM.with(|c| c.borrow_mut().take()) {
            let opens = match &reply {
                Ok(claimed) => {
                    let mut opens = Vec::new();
                    multiview::open_accepted(&proposed, &running, claimed, |p, a| opens.push((p.clone(), a.clone())));
                    opens
                }
                Err(_) => Vec::new(),
            };
            for (p, a) in opens { self.open_claimed_pane(&p, &a); }
            self.finish_claim(&session, &proposed, reply, preserve_note, tx);
            return;
        }
        let handle = self.handle.clone();
        let sess = session.clone();
        let processed = proposed.clone();
        multiview::net::claim_open(&handle, &link, max, &session, chosen.as_deref(), proposed, running,
            move |s, p, a| s.open_claimed_pane(p, a),
            move |s, result, tx| s.finish_claim(&sess, &processed, result, preserve_note, tx));
    }

    /// Gives every open pane an equal share of the session's total playback memory for the current pane count:
    /// opening or closing a pane changes every pane's share, not only the new one's.
    fn rebalance_panes(&self) {
        let panes = self.multiview.as_ref().map_or(0, |m| m.panes.len());
        if panes == 0 { return; }
        let memory = multiview::pane_memory(&self.prefs, panes, crate::ui::tv_layout());
        for lane in self.mv_lanes.values() { lane.shared.set_memory(memory); }
    }

    /// Restores the ordinary single player's full film memory after a Multiview session settles to one pane.
    fn reset_single_memory(&self) {
        let memory = (self.prefs.film_memory(false), self.prefs.film_memory(true));
        for lane in self.mv_lanes.values() { lane.shared.set_memory(memory); }
    }

    /// Saves one pane's place now (or when moved enough) to core's `/api/position`, recording the body for tests.
    fn save_pane_position(&mut self, id: &str, final_: bool, force: bool, now: f64) -> bool {
        let Some(m) = &self.multiview else { return false };
        let Some(pane) = m.panes.iter().find(|p| p.id == id) else { return false };
        let item = pane.item.clone();
        let at = pane.video.checkpoint();
        let dur = pane.video.duration();
        let Some((body, pair)) = pane_position_body(&item, at, dur, final_) else { return false };
        let mut book = self.mv_book.remove(id).unwrap_or_default();
        if !force && book.last_saved == Some(pair) { self.mv_book.insert(id.into(), book); return false; }
        book.last_saved = Some(pair);
        book.saved_at = now;
        self.mv_book.insert(id.into(), book);
        #[cfg(all(engine, test))]
        TEST_POSITIONS.with(|v| v.borrow_mut().push(body.clone()));
        let pane_id = id.to_string();
        net::post_then(&self.handle, "/api/position", body, move |s, result, _| {
            if result.is_err() {
                if let Some(b) = s.mv_book.get_mut(&pane_id) { if b.last_saved == Some(pair) { b.last_saved = None; } }
            }
        });
        true
    }

    /// Saves every pane except the chosen one, whose position the ordinary `Play` saves through `position_body`.
    fn save_other_panes(&mut self, final_: bool, now: f64) {
        let ids: Vec<String> = self.multiview.as_ref().map(|m| {
            m.panes.iter().enumerate().filter(|(i, _)| *i != m.chosen).map(|(_, p)| p.id.clone()).collect()
        }).unwrap_or_default();
        for id in ids { self.save_pane_position(&id, final_, true, now); }
    }

    /// Saves each non-chosen pane's position while it plays and when it pauses, once per poll.
    fn save_polled_panes(&mut self, now: f64, obs: &[Option<PaneObs>]) {
        let mut due: Vec<usize> = Vec::new();
        if let Some(m) = &self.multiview {
            let chosen = m.chosen;
            for (i, pane) in m.panes.iter().enumerate() {
                if i == chosen { continue; }
                if pane.item.media_key.starts_with("live|") || pane.item.media_key.starts_with("past|") { continue; }
                let (playing, at) = match obs.get(i).and_then(|o| o.as_ref()) {
                    Some(o) => (o.playing, o.checkpoint),
                    None => (pane.video.playing(), pane.video.checkpoint()),
                };
                if !self.mv_book.contains_key(pane.id.as_str()) {
                    let id = pane.id.clone();
                    self.mv_book.insert(id, PaneBook::default());
                }
                let book = self.mv_book.get_mut(pane.id.as_str()).expect("the pane's book");
                let paused = book.playing && !playing;
                let moved = book.last_saved.is_none_or(|(t, _)| ((at * 1000.0) as i64 - t).abs() > 3000);
                book.playing = playing;
                if paused || moved || now - book.saved_at > 5.0 { due.push(i); }
            }
        }
        for i in due {
            let Some(id) = self.multiview.as_ref().and_then(|m| m.panes.get(i)).map(|p| p.id.clone()) else { continue };
            self.save_pane_position(&id, false, false, now);
        }
    }

    /// Stops the device holding the refused pane's stream for its key, then adds that pane.
    pub(crate) fn stop_mv_holder(&mut self) {
        #[cfg(engine)]
        {
            let Some(key) = self.mv_holder_key.clone() else { return };
            let Some(h) = self.mv_holder.clone() else { return };
            if self.mv_holder_stopping { return; }
            let Some(session) = self.multiview.as_ref().map(|m| m.session.clone()) else { return };
            self.mv_holder_stopping = true;
            let body = serde_json::json!({ "k": h.plays(&key), "device": h.device, "mine": h.mine }).to_string();
            #[cfg(test)]
            if let Some(reply) = TEST_LOGIN_STOP.with(|c| c.borrow_mut().take()) {
                TEST_STOPPED.with(|v| v.borrow_mut().push(body.clone()));
                let mut tx = Tx::default();
                self.mv_stop_done(&session, &key, &h, reply, &mut tx);
                return;
            }
            net::post_then(&self.handle, "/api/logins/stop", body, move |s, reply, tx| {
                if s.multiview.as_ref().map(|m| m.session.as_str()) != Some(session.as_str()) { return; }
                s.mv_stop_done(&session, &key, &h, reply, tx);
                tx.wake_after(std::time::Duration::from_millis(16));
            });
        }
    }

    /// Handles the answer to stopping the holder of a refused pane: adds the pane when that worked, else says why.
    fn mv_stop_done(&mut self, session: &str, key: &str, h: &in_use::Holder, result: Result<serde_json::Value, String>, tx: &mut Tx) {
        if self.multiview.as_ref().map(|m| m.session.as_str()) != Some(session) || self.mv_holder_key.as_deref() != Some(key) { return; }
        if h.mine || result.as_ref().is_ok_and(|v| v["ok"] == true) {
            let item = self.mv_holder_item.take();
            self.mv_holder = None;
            self.mv_holder_key = None;
            self.mv_holder_stopping = false;
            self.mv_take = Some(key.to_string());
            if let Some(item) = item { self.alongside_add(item, tx); }
        } else {
            self.mv_holder_stopping = false;
            let why = result.ok().and_then(|v| v["error"].as_str().map(str::to_string))
                .unwrap_or_else(|| crate::tf!("app.couldntBeStopped", "name" => h.name));
            if let Some(m) = &mut self.multiview { m.note = Some(why); }
            tx.wake_after(std::time::Duration::from_millis(16));
        }
    }

    /// Opens a pane core accepted with its same id and media key; a rejected or mismatched proposal never calls this.
    /// A live preview of the same stream is taken over rather than closed and asked for again.
    fn open_claimed_pane(&mut self, p: &multiview::Proposed, a: &multiview::Accepted) {
        if a.id != p.id || a.k != p.item.media_key { return; }
        let Some(m) = &self.multiview else { return };
        if m.panes.iter().any(|x| x.id == p.id) || !m.has_room() { return; }
        let panes = m.panes.len() + 1;
        let first = m.panes.is_empty();
        let tv = crate::ui::tv_layout();
        let lane = self.free_lane();
        let previewed = self.mv_preview.take().and_then(|(key, video)| (key == p.item.media_key && lane == 0).then_some(video));
        let start = p.item.start.filter(|ms| *ms > 5_000).map(|ms| ms as f64 / 1000.0).unwrap_or(0.0);
        let take = if self.mv_take.as_deref() == Some(p.item.media_key.as_str()) { self.mv_take.take(); true } else { false };
        let backend = previewed.unwrap_or_else(|| {
            let prefs = multiview::pane_prefs(&self.prefs, panes, tv);
            self.open_pane_lane(lane, play_address(&p.item.media_key, take, true), start, prefs)
        });
        let shared: std::rc::Rc<Box<dyn backend::Backend>> = std::rc::Rc::new(backend);
        let state = pane_state(&**shared);
        let playing = state == multiview::PaneState::Playing;
        let pane = multiview::Pane { id: p.id.clone(), item: p.item.clone(), video: SharedBackend::boxed(&shared), state };
        self.mv_lanes.insert(p.id.clone(), Lane { lane, shared });
        self.mv_book.insert(p.id.clone(), PaneBook { saved_at: self.clock, playing, ..Default::default() });
        if let Some(m) = &mut self.multiview { m.add(pane); }
        self.rebalance_panes();
        if first { self.mv_bound = None; self.sync_mv_volume(); }
        self.bind_chosen();
    }

    /// The answer to a claim: remember capacity and note, keep a refused pane's holder with its key and item (not on the
    /// chosen `Play`, whose stream is playing), and drop pending answers.
    fn finish_claim(&mut self, session: &str, processed: &[multiview::Proposed], result: Result<multiview::Claimed, String>, preserve_note: bool, tx: &mut Tx) {
        if self.multiview.as_ref().is_none_or(|m| m.session.as_str() != session) { return; }
        self.mv_pending.retain(|p| !processed.iter().any(|q| q.id == p.id && q.item.media_key == p.item.media_key));
        let max = self.mv_max_panes();
        match result {
            Ok(claimed) => {
                if !preserve_note || !claimed.rejected.is_empty() {
                    if let Some(m) = &mut self.multiview { m.note = claimed.note.clone(); }
                }
                self.mv_capacity = Some(multiview::Capacity { panes: claimed.panes, device_max: max, limits: claimed.limits.clone(), note: claimed.note.clone() });
                self.mv_holder = None;
                self.mv_holder_key = None;
                self.mv_holder_item = None;
                self.mv_holder_stopping = false;
                if let Some(r) = claimed.rejected.first() {
                    match r.why.as_str() {
                        "holder" => {
                            if let Some(h) = &r.holder {
                                self.mv_holder = Some(h.clone());
                                if let Some(p) = processed.iter().find(|p| p.id == r.id) {
                                    self.mv_holder_key = Some(p.item.media_key.clone());
                                    self.mv_holder_item = Some(p.item.clone());
                                }
                                if let Some(m) = &mut self.multiview { m.note = Some(h.words()); }
                            }
                        }
                        "limit" => {
                            if let Some(m) = &mut self.multiview {
                                if m.note.is_none() {
                                    m.note = Some(crate::t!("This playlist allows one stream at a time. Close one, or add a free channel or your own file.").into());
                                }
                            }
                        }
                        _ => {
                            if let Some(m) = &mut self.multiview {
                                if m.note.is_none() { m.note = Some(crate::t!("That stream can’t be added right now.").into()); }
                            }
                        }
                    }
                }
            }
            Err(_) => {
                if let Some(m) = &mut self.multiview { m.note = Some(crate::t!("Couldn’t add that stream. Try again.").into()); }
            }
        }
        self.mv_take = None;
        #[cfg(linked)]
        devices::presence_changed(self);
        tx.instant();
    }

    /// Gives `State::play` the chosen pane's backend and item, creating the player shell when the session's first
    /// pane was just accepted from the chooser. The chosen pane stays the one ordinary player controls drive.
    fn bind_chosen(&mut self) {
        let Some(m) = &self.multiview else { self.mv_bound = None; return };
        let Some(pane) = m.panes.get(m.chosen) else { self.mv_bound = None; return };
        if self.mv_bound.as_deref() == Some(pane.id.as_str()) && self.play.as_ref().is_some_and(|p| p.video.is_some()) { return; }
        let (id, item, state) = (pane.id.clone(), pane.item.clone(), pane.state.clone());
        let shared = self.mv_lanes.get(&id).map(|l| l.shared.clone());
        let created = self.play.is_none();
        if created {
            let Some(shared) = shared.clone() else { return };
            self.begin_mv_play(&item, &shared, &state);
        } else if let Some(shared) = shared {
            let changed = self.mv_bound.as_deref() != Some(id.as_str()) || self.play.as_ref().is_some_and(|p| p.item.media_key != item.media_key);
            if changed {
                // Flush and save the outgoing pane's place as an ordinary checkpoint before its Play state is replaced:
                // it keeps playing, so a final report here would mark it stopped and release its gate row. Then give
                // the new pane a fresh Play so its prints, intro references and timers never mix with the old item's.
                if let Some(old) = self.mv_bound.clone() { self.save_pane_position(&old, false, true, self.clock); }
                if let Some(old) = &mut self.play { flush_tap(old); }
                let controls = self.play.as_ref().map(|p| (p.volume, p.muted, p.fill, p.fill_auto, p.shown_until));
                let (checkpoint, duration) = (shared.checkpoint(), shared.duration());
                let start = if checkpoint.is_finite() && checkpoint > 0.0 { checkpoint } else { 0.0 };
                let mut fresh = self.make_play(item.clone(), Vec::new(), SharedBackend::boxed(&shared), start, false);
                if let Some((volume, muted, fill, fill_auto, shown_until)) = controls {
                    fresh.volume = volume; fresh.muted = muted; fresh.fill = fill; fresh.fill_auto = fill_auto; fresh.shown_until = shown_until;
                }
                let max = fresh.volume_max();
                fresh.volume = fresh.volume.clamp(0.0, max);
                fresh.offset = 0.0;
                fresh.checkpoint = checkpoint;
                fresh.duration = duration;
                fresh.opened = state == multiview::PaneState::Playing;
                fresh.error = match &state { multiview::PaneState::Failed(why) => Some(why.clone()), _ => None };
                fresh.saved_at = self.clock;
                fresh.apply_volume();
                self.play = Some(fresh);
            }
        }
        self.mv_play_lane = self.mv_lanes.get(&id).map_or(0, |l| l.lane);
        self.mv_bound = Some(id);
        self.sync_mv_volume();
        self.prime_subtitles();
        #[cfg(linked)]
        devices::presence_changed(self);
    }

    /// Builds the ordinary player around the first pane accepted from an empty Multiview chooser.
    fn begin_mv_play(&mut self, item: &Playing, shared: &std::rc::Rc<Box<dyn backend::Backend>>, state: &multiview::PaneState) {
        self.flush_volume();
        #[cfg(linked)]
        devices::playback_changed(self);
        if self.play.is_none() && self.live.played_from.is_none() { self.live.played_from = self.last_focus_key.clone(); }
        self.reset_player_popovers();
        self.downloads_open = false;
        self.menu = None;
        if self.open.is_empty() && self.personal_collection.is_none() { self.focus_back = None; }
        self.dismiss_show_sources();
        self.tv_context = None;
        self.tv_context_restore = None;
        self.tv_focus_ctx = None;
        self.cancel_tv_holds();
        self.clear_card_grow();
        self.pin_entry = None;
        self.play_focus_pending = true;
        self.images.on_route_change();
        let start = item.start.filter(|ms| *ms > 5_000).map(|ms| ms as f64 / 1000.0).unwrap_or(0.0);
        let mut p = self.make_play(item.clone(), vec![], SharedBackend::boxed(shared), start, false);
        let max = p.volume_max();
        p.volume = p.volume.clamp(0.0, max);
        p.offset = 0.0;
        p.checkpoint = shared.checkpoint();
        p.duration = shared.duration();
        p.opened = *state == multiview::PaneState::Playing;
        p.error = match state { multiview::PaneState::Failed(why) => Some(why.clone()), _ => None };
        p.apply_volume();
        self.play = Some(p);
        self.mv_bound = None;
    }

    /// Sends the user's volume (or zero while muted) to the chosen pane when it changed; other panes stay silent.
    fn sync_mv_volume(&mut self) {
        let desired = self.play.as_ref().map_or(1.0, |p| if p.muted { 0.0 } else { p.volume });
        if (desired - self.mv_volume).abs() < 1e-6 { return; }
        self.mv_volume = desired;
        if let Some(m) = &mut self.multiview { m.set_volume(desired); }
    }

    /// Gets this device's current Multiview capacity for the chooser (core's cached accounts; no provider ask).
    fn fetch_mv_capacity(&self) {
        let max = self.mv_max_panes();
        let session = self.multiview.as_ref().map(|m| m.session.clone());
        let handle = self.handle.clone();
        multiview::net::capacity(&handle, max, move |s, result, tx| {
            let Ok(cap) = result else { return };
            if s.multiview.as_ref().map(|m| m.session.clone()) != session { return; }
            s.mv_capacity = Some(cap.clone());
            if let Some(m) = &mut s.multiview {
                if m.note.is_none() { m.note = cap.note; }
            }
            tx.instant();
        });
    }

    /// Opens the Multiview chooser. A stream already playing becomes the first pane (its backend moves without
    /// opening another connection); from a game/channel page nothing starts until a chooser row is chosen.
    /// `from` names the entry it was pressed on, kept as the player's exit origin when there was no player yet.
    pub fn open_alongside(&mut self, from: &str, tx: &mut Tx) {
        #[cfg(engine)]
        if let Some(preview) = self.live.lift_preview() { self.mv_preview = Some(preview); }
        if self.multiview.is_some() {
            self.mv_chooser = true;
            tx.instant();
            return;
        }
        let session = Self::next_mv_session();
        self.mv_max = multiview::max_panes(crate::ui::phone_layout());
        self.mv_chooser = true;
        self.mv_capacity = None;
        self.mv_holder = None;
        self.mv_holder_key = None;
        self.mv_holder_item = None;
        self.mv_holder_stopping = false;
        self.mv_take = None;
        self.mv_book.clear();
        self.mv_lanes.clear();
        self.mv_pending.clear();
        self.mv_bound = None;
        self.mv_seq = 0;
        if self.play.is_none() && !from.is_empty() { self.live.played_from = Some(from.to_string()); }
        let existing = self.play.as_mut().and_then(|p| {
            let video = p.video.take()?;
            Some((p.item.clone(), video, p.volume, p.muted))
        });
        let mut m = multiview::Multiview::new_for(session, crate::ui::phone_layout());
        if let Some((item, video, volume, muted)) = existing {
            let shared: std::rc::Rc<Box<dyn backend::Backend>> = std::rc::Rc::new(video);
            let state = pane_state(&**shared);
            let pane = multiview::Pane { id: "p0".into(), item, video: SharedBackend::boxed(&shared), state };
            self.mv_lanes.insert("p0".into(), Lane { lane: self.mv_play_lane, shared: shared.clone() });
            m.add(pane);
            let user = if muted { 0.0 } else { volume };
            self.mv_volume = user;
            m.set_volume(user);
            self.mv_seq = 1;
            self.mv_bound = Some("p0".into());
            let saved_at = self.clock;
            let last_saved = self.play.as_ref().and_then(|p| p.last_saved);
            let playing = self.play.as_ref().is_some_and(|p| p.playing());
            self.mv_book.insert("p0".into(), PaneBook { saved_at, last_saved, playing, ..Default::default() });
            if let Some(p) = self.play.as_mut() {
                p.video = Some(SharedBackend::boxed(&shared));
                p.apply_volume();
            }
            self.prime_subtitles();
        }
        self.multiview = Some(m);
        self.rebalance_panes();
        #[cfg(not(test))]
        self.fetch_mv_capacity();
        #[cfg(linked)]
        devices::presence_changed(self);
        tx.instant();
    }

    /// Adds one stream to the open Multiview session after core accepts it; a full device or a duplicate asks
    /// nothing. The claim reply's note and any holder are put in `Multiview::note` and `State::mv_holder`.
    pub fn alongside_add(&mut self, item: Playing, tx: &mut Tx) {
        let Some(m) = &self.multiview else { return };
        if item.media_key.is_empty() { return; }
        let max = self.mv_max_panes();
        let cap = if m.has_room() { max } else { m.panes.len() };
        if !m.has_room() || m.panes.len() + self.mv_pending.len() >= max {
            if let Some(m) = &mut self.multiview { m.note = Some(crate::tp!("app.atMostStreams", cap.max(1) as u64)); }
            tx.instant();
            return;
        }
        if m.panes.iter().any(|p| p.item.media_key == item.media_key)
            || self.mv_pending.iter().any(|p| p.item.media_key == item.media_key) { return; }
        let id = self.next_pane_id();
        self.mv_pending.push(multiview::Proposed::new(id, item));
        if let Some(m) = &mut self.multiview { m.note = None; }
        self.mv_holder = None;
        self.mv_holder_key = None;
        self.mv_holder_item = None;
        self.mv_holder_stopping = false;
        if let Some(p) = &mut self.play { p.in_use.holder = None; }
        self.request_claim(false, tx);
    }

    /// Makes pane `n` the audible one and gives the ordinary player controls its backend and item.
    pub fn alongside_choose(&mut self, n: usize, tx: &mut Tx) {
        let Some(m) = &mut self.multiview else { return };
        if n >= m.panes.len() { return; }
        m.choose(n);
        self.bind_chosen();
        let chosen = self.multiview.as_ref().map_or(0, |m| m.chosen);
        tx.instant();
        tx.focus_when_shown(format!("mv-choose-{chosen}"), true);
    }

    /// Swaps pane `n` with the chosen/big slot; the chosen slot keeps the sound and now holds pane `n`.
    pub fn alongside_swap(&mut self, n: usize) {
        let Some(m) = &mut self.multiview else { return };
        let before = m.panes.get(m.chosen).map(|p| p.id.clone());
        m.swap(n);
        if m.panes.get(m.chosen).map(|p| p.id.clone()) != before { self.bind_chosen(); }
    }

    /// Toggles the arrangement between Focus and Grid; during pane full screen the change waits for Back.
    pub fn alongside_layout(&mut self) {
        let Some(m) = &mut self.multiview else { return };
        let next = match m.layout { multiview::Arrangement::Focus => multiview::Arrangement::Grid, multiview::Arrangement::Grid => multiview::Arrangement::Focus };
        m.set_layout(next);
        #[cfg(linked)]
        devices::presence_changed(self);
    }

    /// Makes pane `n` fill the player for a moment (the chosen one and the only sound); Back restores the rest.
    pub fn alongside_full(&mut self, n: usize, tx: &mut Tx) {
        let Some(m) = &mut self.multiview else { return };
        if n >= m.panes.len() { return; }
        m.full(n);
        self.bind_chosen();
        tx.instant();
        tx.focus_when_shown(format!("mv-choose-{n}"), true);
    }

    /// Back from pane full screen restores the exact previous layout and chosen pane; Back from the grid leaves
    /// Multiview and the player, saving the chosen position and releasing the core session.
    pub fn alongside_back(&mut self, tx: &mut Tx) {
        let Some(m) = &mut self.multiview else { return };
        if !m.back() {
            self.stop(tx);
            return;
        }
        self.bind_chosen();
        let chosen = self.multiview.as_ref().map_or(0, |m| m.chosen);
        tx.instant();
        tx.focus_when_shown(format!("mv-choose-{chosen}"), true);
    }

    /// Closes pane `n`; the last one leaves the player normally. The removed pane's backend is dropped and its lane
    /// freed, and core is told the smaller set so its slots are released.
    pub fn alongside_close(&mut self, n: usize, tx: &mut Tx) {
        let Some(m) = &self.multiview else { return };
        if n >= m.panes.len() { return; }
        let id = m.panes[n].id.clone();
        self.save_pane_position(&id, true, true, self.clock);
        self.mv_lanes.remove(&id);
        self.mv_book.remove(&id);
        let last = self.multiview.as_mut().map(|m| m.close(n)).unwrap_or(false);
        if last {
            self.stop(tx);
            return;
        }
        self.bind_chosen();
        self.rebalance_panes();
        if self.mv_can_settle() { self.settle_multiview(tx); }
        else { self.request_claim(false, tx); tx.instant(); }
    }

    /// Reopens one pane on its own lane, keeping lane, id and the chosen `Play` bound to the new backend.
    fn reopen_pane(&mut self, id: &str, at: f64, delay: std::time::Duration, take: bool) -> bool {
        let Some(panes) = self.multiview.as_ref().map(|m| m.panes.len()) else { return false };
        let Some(lane) = self.mv_lanes.get(id).map(|l| l.lane) else { return false };
        let Some(key) = self.multiview.as_ref().and_then(|m| m.panes.iter().find(|p| p.id == id)).map(|p| p.item.media_key.clone()) else { return false };
        let chosen = self.multiview.as_ref().is_some_and(|m| m.panes.get(m.chosen).is_some_and(|p| p.id == id));
        if chosen {
            if let Some(p) = &mut self.play {
                flush_tap(p);
                reset_tap(p);
                p.error = None;
                p.opened = false;
                p.offset = at;
                p.checkpoint = at;
                p.retry_at = 0.0;
                p.retry_requested = false;
                p.stuck_at = None;
                p.lead = f64::NEG_INFINITY;
                p.saved_at = self.clock;
            }
        }
        let prefs = multiview::pane_prefs(&self.prefs, panes, crate::ui::tv_layout());
        let url = play_address(&key, take, true);
        let backend = self.open_pane_lane(lane, url, at, prefs);
        let shared: std::rc::Rc<Box<dyn backend::Backend>> = std::rc::Rc::new(backend);
        let state = pane_state(&**shared);
        let proxy = SharedBackend::boxed(&shared);
        if chosen {
            let volume = self.play.as_ref().map_or(1.0, |p| if p.muted { 0.0 } else { p.volume });
            proxy.set_audible(true, volume);
        } else {
            proxy.set_audible(false, 0.0);
        }
        if let Some(l) = self.mv_lanes.get_mut(id) { l.shared = shared.clone(); }
        if let Some(m) = &mut self.multiview {
            if let Some(p) = m.panes.iter_mut().find(|p| p.id == id) { p.video = proxy; p.state = state.clone(); }
        }
        if chosen {
            if let Some(p) = &mut self.play {
                p.video = Some(SharedBackend::boxed(&shared));
                p.opened = state == multiview::PaneState::Playing;
                p.duration = shared.duration();
                p.checkpoint = at;
                p.offset = at;
                p.error = match &state { multiview::PaneState::Failed(why) => Some(why.clone()), _ => None };
                p.last_saved = None;
                p.apply_volume();
            }
            self.prime_subtitles();
        }
        self.rebalance_panes();
        true
    }

    /// Marks a pane failed with its error shown on the chosen player too, when that is this pane.
    fn mark_pane_failed(&mut self, id: &str, why: &str, error: String, changed: &mut bool) {
        let next = multiview::PaneState::Failed(why_words(why));
        if let Some(p) = self.multiview.as_mut().and_then(|m| m.panes.iter_mut().find(|p| p.id == id)) {
            if p.state != next { p.state = next; *changed = true; }
        }
        if self.mv_bound.as_deref() == Some(id) {
            if let Some(p) = &mut self.play {
                if p.error.as_deref() != Some(error.as_str()) { p.error = Some(error); *changed = true; }
            }
        }
    }

    /// Polls every pane: updates its opening/playing/failed state, reconnects a dropped pane as the single player
    /// would, rolls back a pane whose decoder refused the stream, and saves each non-chosen pane's place.
    pub(crate) fn poll_multiview(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(m) = &self.multiview else { return false };
        if m.panes.get(m.chosen).is_some_and(|p| self.mv_bound.as_deref() != Some(p.id.as_str())) { self.bind_chosen(); }
        self.sync_mv_volume();
        let mut changed = false;
        let mut failed: Vec<String> = Vec::new();
        let mut obs: Vec<Option<PaneObs>> = Vec::new();
        if let Some(m) = &mut self.multiview {
            obs.reserve(m.panes.len());
            for p in m.panes.iter_mut() {
                let o = if p.video.engine_unsupported() { None } else { Some(pane_obs(&*p)) };
                let next = match &o {
                    None => multiview::PaneState::Unsupported,
                    Some(o) => {
                        if let Some(why) = &o.failed {
                            multiview::PaneState::Failed(why.clone())
                        } else if o.ended {
                            p.state.clone()
                        } else if o.playing || !o.loading {
                            multiview::PaneState::Playing
                        } else {
                            multiview::PaneState::Opening
                        }
                    }
                };
                obs.push(o);
                if p.state != next { p.state = next; changed = true; }
                if p.state == multiview::PaneState::Unsupported { failed.push(p.id.clone()); }
            }
        }
        if !failed.is_empty() {
            let before = self.multiview.as_ref().map_or(0, |m| m.panes.len());
            for id in &failed {
                let at = self.multiview.as_ref().and_then(|m| m.panes.iter().position(|p| &p.id == id));
                if let Some(i) = at {
                    self.mv_lanes.remove(id);
                    self.mv_book.remove(id);
                    if i < obs.len() { obs.remove(i); }
                    let last = self.multiview.as_mut().map(|m| m.close(i)).unwrap_or(false);
                    if last { self.stop(tx); return true; }
                }
            }
            let after = self.multiview.as_ref().map_or(0, |m| m.panes.len());
            if let Some(m) = &mut self.multiview {
                m.note = Some(crate::tf!("app.cantDecodeStreams", "before" => before, "after" => after));
            }
            self.bind_chosen();
            self.rebalance_panes();
            self.request_claim(true, tx);
            changed = true;
        }
        let others = self.live.more_to_try();
        let panes = self.multiview.as_ref().map_or(0, |m| m.panes.len());
        if obs.len() < panes {
            if let Some(m) = &self.multiview {
                for p in m.panes.iter().skip(obs.len()) {
                    obs.push(if p.video.engine_unsupported() { None } else { Some(pane_obs(&*p)) });
                }
            }
        }
        enum Step { Done, Retry, Why(String), Ended }
        for i in 0..panes {
            let (live, opening_state, playing_state, o) = {
                let Some(p) = self.multiview.as_ref().and_then(|m| m.panes.get(i)) else { continue };
                if matches!(&p.state, multiview::PaneState::Unsupported) { continue; }
                let Some(Some(o)) = obs.get(i) else { continue };
                (p.item.media_key.starts_with("live|"),
                    matches!(&p.state, multiview::PaneState::Opening),
                    matches!(&p.state, multiview::PaneState::Playing), o)
            };
            let checkpoint = o.checkpoint;
            let mut step = Step::Done;
            {
                let Some(p) = self.multiview.as_ref().and_then(|m| m.panes.get(i)) else { continue };
                if !self.mv_book.contains_key(p.id.as_str()) {
                    let id = p.id.clone();
                    self.mv_book.insert(id, PaneBook::default());
                }
                let book = self.mv_book.get_mut(p.id.as_str()).expect("the pane's book");
                if book.recovery_tries > 0 && o.playing && !o.loading && now - book.recovered_at > 60.0 { book.recovery_tries = 0; }
                if book.retry_at > 0.0 {
                    if now >= book.retry_at {
                        book.retry_at = 0.0;
                        book.busy_tries = 0;
                        book.recovery_tries = 0;
                        book.gave_up = false;
                        step = Step::Retry;
                    }
                } else {
                    if o.playing { book.has_played = true; }
                    let stuck = if playing_state && o.stalled {
                        let at = *book.stuck_at.get_or_insert(now);
                        let limit = if book.has_played { STUCK } else { NEVER_BEGAN };
                        if now - at > limit {
                            let why = if book.has_played { STOPPED_COMING } else { NEVER_PLAYED }.to_string();
                            book.stuck_at = None;
                            book.has_played = false;
                            Some(why)
                        } else { None }
                    } else { book.stuck_at = None; None };
                    let why = o.failed.clone()
                        .or_else(|| (o.timed_out && now - book.refused_at > 20.0).then(|| "5XX: open timed out".to_string()))
                        .or(stuck);
                    if let Some(why) = why {
                        if !book.gave_up { step = Step::Why(why); }
                    } else if o.ended {
                        step = Step::Ended;
                    }
                }
            }
            match step {
                Step::Done => {}
                Step::Retry => {
                    let Some(id) = self.multiview.as_ref().and_then(|m| m.panes.get(i)).map(|p| p.id.clone()) else { continue };
                    let book = self.mv_book.remove(&id).unwrap_or_default();
                    let at = if live { 0.0 } else { checkpoint };
                    if self.reopen_pane(&id, at, std::time::Duration::ZERO, false) { changed = true; obs[i] = None; }
                    self.mv_book.insert(id, book);
                }
                Step::Why(why) => {
                    let Some(id) = self.multiview.as_ref().and_then(|m| m.panes.get(i)).map(|p| p.id.clone()) else { continue };
                    let mut book = self.mv_book.remove(&id).unwrap_or_default();
                    if too_busy(&why) {
                        let limit = if timed_out(&why) { 5 } else { 10 };
                        if book.busy_tries < limit {
                            book.busy_tries += 1;
                            if !live { self.save_pane_position(&id, false, true, now); }
                            let at = if live { 0.0 } else { checkpoint };
                            if self.reopen_pane(&id, at, std::time::Duration::from_secs(2), false) { changed = true; obs[i] = None; }
                        } else {
                            book.busy_tries = 0;
                            book.retry_at = now + if timed_out(&why) { 10.0 } else { 2.0 };
                            let msg = crate::t!("The provider is busy: another stream is using your connection. Retrying automatically…").to_string();
                            self.mark_pane_failed(&id, &why, msg, &mut changed);
                        }
                    } else {
                        let most = if live && !others { 4 } else { 2 };
                        if (!opening_state || book.recovery_tries > 0) && book.recovery_tries < most {
                            book.recovery_tries += 1;
                            book.recovered_at = now;
                            if !live { self.save_pane_position(&id, false, true, now); }
                            let at = if live { 0.0 } else { checkpoint };
                            if self.reopen_pane(&id, at, std::time::Duration::from_secs(book.recovery_tries as u64), false) { changed = true; obs[i] = None; }
                        } else {
                            book.gave_up = true;
                            let msg = cannot_play(&why);
                            self.mark_pane_failed(&id, &why, msg, &mut changed);
                        }
                    }
                    self.mv_book.insert(id, book);
                }
                Step::Ended => {
                    let Some(id) = self.multiview.as_ref().and_then(|m| m.panes.get(i)).map(|p| p.id.clone()) else { continue };
                    let mut book = self.mv_book.remove(&id).unwrap_or_default();
                    if live && book.recovery_tries < 4 && !book.gave_up {
                        book.recovery_tries += 1;
                        book.recovered_at = now;
                        if self.reopen_pane(&id, 0.0, std::time::Duration::from_secs(book.recovery_tries as u64), false) { changed = true; obs[i] = None; }
                    } else {
                        book.gave_up = true;
                        let why = if live { BROADCAST_ENDED } else { crate::t!("This stream ended.") };
                        let msg = if live { crate::t!("The live broadcast ended.").to_owned() } else { why.to_owned() };
                        self.mark_pane_failed(&id, why, msg, &mut changed);
                    }
                    self.mv_book.insert(id, book);
                }
            }
        }
        self.save_polled_panes(now, &obs);
        let (opening, playing) = self.multiview.as_ref().map_or((false, false), |m| {
            m.panes.iter().enumerate().fold((false, false), |(o, p), (i, pane)| {
                let plays = match obs.get(i).and_then(|o| o.as_ref()) {
                    Some(o) => o.playing,
                    None => pane.video.playing(),
                };
                (o || pane.state == multiview::PaneState::Opening, p || plays)
            })
        });
        if opening { tx.wake_after(std::time::Duration::from_millis(16)); }
        else if playing { tx.wake_after(std::time::Duration::from_millis(250)); }
        if changed {
            #[cfg(linked)]
            devices::presence_changed(self);
        }
        changed
    }

    /// Releases the core Multiview session (from the network side, after any earlier write's answer).
    fn end_multiview(&mut self, m: &multiview::Multiview) {
        #[cfg(test)]
        { TEST_ENDED.with(|v| v.borrow_mut().push(m.session.clone())); }
        #[cfg(not(test))]
        multiview::net::end(&m.link, &m.session);
    }

    /// Whether Multiview can collapse to the ordinary single player: the chooser is closed, at most one pane is
    /// playing, no claim is still on its way (ending now would overtake the answer and drop that pane), and no
    /// holder card is waiting for its take/leave action.
    fn mv_can_settle(&self) -> bool {
        !self.mv_chooser && self.mv_pending.is_empty() && self.mv_holder.is_none()
            && self.multiview.as_ref().is_some_and(|m| m.panes.len() <= 1)
    }

    /// Releases Multiview whenever it holds at most one pane, the chooser is closed and no claim is pending, so the
    /// ordinary single player (reconnect, busy retry, in-use polling, next episode and its keys) runs again; the
    /// chosen backend stays playing.
    pub(crate) fn settle_multiview(&mut self, tx: &mut Tx) {
        if !self.mv_can_settle() { return; }
        let keep = self.multiview.as_ref().is_some_and(|m| !m.panes.is_empty());
        if keep { self.bind_chosen(); }
        if keep { self.reset_single_memory(); }
        self.drop_multiview();
        #[cfg(linked)]
        devices::presence_changed(self);
        tx.instant();
    }

    /// Ends an empty session from the chooser's close unless a claim is still on its way; that claim must answer
    /// before the session settles. Internal stops end it at once through `drop_multiview`.
    fn release_multiview(&mut self) {
        if self.mv_pending.is_empty() { self.drop_multiview(); }
    }

    /// Ends the session now and forgets its panes, lanes and note. The chosen backend stays alive through `play`
    /// until `stop` has saved its position.
    fn drop_multiview(&mut self) {
        if let Some(m) = self.multiview.take() {
            self.end_multiview(&m);
            // Hand Android's hosts their full frame back now: leaving to a page never draws the single player.
            #[cfg(engine)]
            crate::ui::multiview::leave_bounds();
            self.mv_lanes.clear();
            self.mv_book.clear();
            self.mv_pending.clear();
            self.mv_chooser = false;
            self.mv_capacity = None;
            self.mv_holder = None;
            self.mv_holder_key = None;
            self.mv_holder_item = None;
            self.mv_holder_stopping = false;
            self.mv_take = None;
            self.mv_preview = None;
            self.mv_bound = None;
            self.mv_max = 0;
            self.mv_seq = 0;
        }
    }
}

fn update_checkpoint(p: &mut Play) {
    if p.is_live() || p.error.is_some() { return; }
    #[cfg(engine)]
    if let Some(v) = &p.video {
        // An add-on's clip about why there's no film says nothing of how far the film was watched.
        if p.from_addon() && !v.loading() && stand_in_clip(v.duration()) { return; }
        if !v.loading() {
            let at = v.checkpoint();
            if at.is_finite() && at >= 0.0 { p.checkpoint = at; }
            let duration = v.duration();
            if duration.is_finite() && duration > 0.0 { p.duration = duration; }
        }
        return;
    }
    if p.opened && p.player.as_ref().is_some_and(|pl| matches!(pl.state(), rune::PlayerState::Playing | rune::PlayerState::Ready | rune::PlayerState::Ended)) {
        let at = p.time();
        if at.is_finite() && at >= 0.0 { p.checkpoint = at; }
    }
}

/// Where the player opens a media key: a recording's file route (a finished file's ranges, or a growing one), else the
/// direct address every other key uses.
fn recording_route(job: &str) -> String { net::url(&format!("/api/recordings/file/{}", crate::enc(job))) }

fn play_address(key: &str, take: bool, beside: bool) -> String {
    match key.strip_prefix("rec|") {
        Some(job) => recording_route(job),
        None => in_use::address(key, take, beside),
    }
}

/// The route core's ffmpeg feeds a browser or Media Foundation player, at `at` seconds; a Multiview pane asks beside
/// its others so core keeps their gate rows.
#[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
fn stream_address(key: &str, at: f64, beside: bool) -> String {
    net::url(&format!("/api/stream?k={}&t={at:.1}{}", crate::enc(key), if beside { "&beside=1" } else { "" }))
}

/// The same for a `Play` that is already open, keeping the take/normal address for other keys.
fn play_play_address(p: &Play) -> String {
    if let Some(url) = &p.item.room_media { return url.clone(); }
    match p.item.media_key.strip_prefix("rec|") {
        Some(job) => recording_route(job),
        None => p.address(),
    }
}

/// [final_]: playback paused, stopped or moved on. Core sends a final position to the account at once; others it
/// keeps locally and shares nearby at once, and sends to the account at most once a minute (every save here is 5 s
/// apart while playing, and each account write reaches every signed-in device).
fn position_body(p: &mut Play, force: bool, final_: bool) -> Option<String> {
    if p.is_live() || p.is_past() || p.item.media_key.starts_with("rec|") || p.item.media_key.is_empty() || p.item.room_media.is_some() || (!p.opened && p.last_saved.is_none()) { return None; }
    update_checkpoint(p);
    let at = if p.duration > 0.0 { p.checkpoint.min(p.duration) } else { p.checkpoint };
    let (t, d) = ((at * 1000.0) as i64, (p.duration * 1000.0) as i64);
    if t < 5_000 && p.last_saved.is_none() { return None; }
    if !force && p.last_saved == Some((t, d)) { return None; }
    p.last_saved = Some((t, d));
    let mut body = serde_json::json!({ "key": p.item.media_key, "p": t, "d": d });
    if final_ { body["final"] = serde_json::json!(true); }
    Some(body.to_string())
}

/// The position body for a Multiview pane that is not chosen (so it has no `Play`): non-live streams only, from 5 s
/// on, with the same wire shape as `position_body`.
#[cfg(engine)]
fn pane_position_body(item: &Playing, at: f64, duration: f64, final_: bool) -> Option<(String, (i64, i64))> {
    let key = item.media_key.as_str();
    if key.is_empty() || key.starts_with("live|") || key.starts_with("past|") || key.starts_with("rec|") { return None; }
    if !at.is_finite() || at < 0.0 { return None; }
    let d = if duration.is_finite() && duration > 0.0 { duration } else { 0.0 };
    let at = if d > 0.0 { at.min(d) } else { at };
    let (t, d) = ((at * 1000.0) as i64, (d * 1000.0) as i64);
    if t < 5_000 { return None; }
    let mut body = serde_json::json!({ "key": key, "p": t, "d": d });
    if final_ { body["final"] = serde_json::json!(true); }
    Some((body.to_string(), (t, d)))
}

/// Fingerprints of tap samples (8 kHz mono s16 from the engine's own decoding), via core's prints.
/// `skips::prints` operates on unnormalized i16-scale floats (`rms > 160.0` silence gate).
#[cfg(engine)]
fn audio_prints_of(buf: &[i16]) -> Vec<u32> {
    let f: Vec<f32> = buf.iter().map(|&x| x as f32).collect();
    jasktv_core::audio_prints(&f)
}

#[cfg(engine)]
fn audio_prints_of_chunks(samples: &SampleBuf) -> Vec<u32> {
    let mut f = Vec::with_capacity(samples.len());
    for chunk in samples.chunks() { f.extend(chunk.iter().map(|&x| x as f32)); }
    jasktv_core::audio_prints(&f)
}

/// Queues one tap segment's 32 kHz PCM for core's embedding classifier. The snapshot shares
/// the immutable chunked buffer (the buffer keeps collecting) and the byte conversion and
/// gzip run on net's background tap worker — never on the UI poll. This is audio already
/// decoded for playback: no extra provider stream, and core (wherever it runs) infers. True
/// when queued, or when core already has an equal/longer snapshot of this segment.
#[cfg(engine)]
fn submit_pcm_segment(p: &Play, head: bool, final_: bool, completed: Option<SampleBuf>) -> bool {
    let buf = if head { &p.head32_buf } else { &p.tail32_buf };
    let samples = completed.unwrap_or_else(|| buf.snapshot());
    if samples.len() < 30 * 32000 { return true; }
    let key = p.item.media_key.clone();
    let duration = p.duration;
    let from = if head { p.head32_from } else { p.tail32_from };
    let group = format!("pcm|{}|{}|{from:.6}", key, if head { "head" } else { "tail" });
    let target = net::url(&format!("/api/skips/pcm?k={}&duration={}&kind={}&from={}", enc(&key), duration, if head { "head" } else { "tail" }, from));
    let len = samples.len();
    net::background(group, len, final_, move || {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        {
            use std::io::Write as _;
            let mut raw = Vec::with_capacity(16 * 1024);
            let mut in_batch = 0usize;
            for chunk in samples.chunks() {
                for sample in chunk {
                    raw.extend_from_slice(&sample.to_le_bytes());
                    in_batch += 1;
                    if in_batch == 8192 {
                        if gz.write_all(&raw).is_err() { return; }
                        raw.clear();
                        in_batch = 0;
                    }
                }
            }
            if in_batch > 0 && gz.write_all(&raw).is_err() { return; }
        }
        let Ok(body) = gz.finish() else { return };
        net::post_tap(&target, &body, true);
    })
}

/// Queues one tap segment's fingerprints for core, which compares it with neighbouring
/// episodes and shares the detected ranges. The FFT runs on the background tap worker.
/// Nothing is fetched from the provider: this is audio the engine already decoded to play.
#[cfg(engine)]
fn submit_tap_segment(p: &Play, head: bool, final_: bool) -> bool {
    let buf = if head { &p.head_buf } else { &p.tail_buf };
    if buf.len() < 30 * 8000 { return true; }
    let samples = buf.snapshot();
    let key = p.item.media_key.clone();
    let duration = p.duration;
    let from = if head { p.head_from } else { p.tail_from };
    let group = format!("prints|{}|{}|{from:.6}", key, if head { "head" } else { "tail" });
    let target = net::url("/api/skips/prints");
    let len = samples.len();
    net::background(group, len, final_, move || {
        let prints = audio_prints_of_chunks(&samples);
        if prints.len() < 234 { return; } // under ~30 s: nothing to compare yet
        let mut body = serde_json::json!({ "key": key, "duration": duration });
        if head { body["head"] = serde_json::json!({ "from": from, "prints": prints }); }
        else { body["tail"] = serde_json::json!({ "from": from, "prints": prints }); }
        net::post_tap(&target, body.to_string().as_bytes(), false);
    })
}

/// Enqueues whatever tap segments this play has collected beyond what was already sent,
/// without marking them done (a seek flush must not stop the next segment recapturing).
#[cfg(engine)]
fn enqueue_tap_segments(p: &Play, final_: bool) {
    if p.is_live() || p.is_past() { return; }
    if !p.head_done && p.head_buf.len() >= 30 * 8000 && p.head_buf.len() > p.head_sent { submit_tap_segment(p, true, final_); }
    if !p.pcm_head_done && p.head32_buf.len() >= 30 * 32000 && p.head32_buf.len() > p.pcm_head_sent { submit_pcm_segment(p, true, final_, None); }
    if p.tail_active && !p.tail_done && p.tail_buf.len() >= 30 * 8000 && p.tail_buf.len() > p.tail_sent { submit_tap_segment(p, false, final_); }
    if p.tail_active && !p.pcm_tail_done && p.tail32_buf.len() >= 30 * 32000 && p.tail32_buf.len() > p.pcm_tail_sent { submit_pcm_segment(p, false, final_, None); }
}

/// Uploads whatever tap segments this play collected (called whenever playback of it ends),
/// and marks them sent so the generation branch won't recapture a head core already has.
#[cfg(engine)]
fn flush_tap(p: &mut Play) {
    if p.is_live() || p.is_past() { return; }
    enqueue_tap_segments(p, true);
    if !p.head_done && p.head_buf.len() >= 30 * 8000 { p.head_done = true; p.head_uploaded = true; }
    if !p.pcm_head_done && p.head32_buf.len() >= 30 * 32000 { p.pcm_head_done = true; p.pcm_head_uploaded = true; }
    if p.tail_active && !p.tail_done && p.tail_buf.len() >= 30 * 8000 { p.tail_done = true; }
    if p.tail_active && !p.pcm_tail_done && p.tail32_buf.len() >= 30 * 32000 { p.pcm_tail_done = true; }
    if p.tail_done && p.pcm_tail_done { p.tail_active = false; }
}

/// Drops all in-progress tap capture (after a flush), back to the uninitialised sentinel:
/// a fresh backend's generation counter starts at 0 and must not collide with the old one's.
#[cfg(engine)]
fn reset_tap(p: &mut Play) {
    p.tap_gen = u32::MAX;
    p.tap_pts = -1.0;
    p.tap_from = 0;
    p.tap32_from = 0;
    p.head_buf.clear();
    p.head32_buf.clear();
    p.tail_buf.clear();
    p.tail_sent = 0;
    p.tail32_buf.clear();
    p.head_from = 0.0;
    p.head32_from = 0.0;
    p.tail_from = 0.0;
    p.tail32_from = 0.0;
    p.tail_active = false;
    p.head_sent = 0;
    p.pcm_head_sent = 0;
    p.pcm_tail_sent = 0;
    p.head_match = LiveMatcher::default();
    p.tail_match = LiveMatcher::default();
}

/// Seconds per fingerprint frame (1024 samples at 8 kHz), as core's prints.
const PRINT_STEP: f64 = 1024.0 / 8000.0;

/// Extends running prints from new tap samples. `skips::prints` emits frame 0 as 0 (`prev = None`)
/// and frames 1.. from spectral differences, so we need at least 3072 samples (two overlapping
/// 2048-sample windows) and retain the trailing 2048-sample overlap as the next batch's `prev`.
#[cfg(engine)]
fn feed_prints(carry: &mut Vec<i16>, prints: &mut Vec<u32>, samples: &SampleBuf, from: usize) {
    let mut skip = from;
    for chunk in samples.chunks() {
        if skip >= chunk.len() { skip -= chunk.len(); continue; }
        carry.extend_from_slice(&chunk[skip..]);
        skip = 0;
    }
    if carry.len() < 3072 { return; }
    let res = audio_prints_of(carry);
    if res.len() > 1 {
        let start = if prints.is_empty() { 0 } else { 1 };
        prints.extend_from_slice(&res[start..]);
        carry.drain(..(res.len() - 1) * 1024);
    }
}

/// Where a reference stretch (another episode's intro/credits frames) starts in this play's prints:
/// the first offset with ≥90% agreeing non-silent frames over at least ~10 s.
#[cfg(engine)]
fn live_match(prints: &[u32], refr: &[u32]) -> Option<usize> {
    if refr.len() < 80 || prints.len() < 80 { return None; }
    for off in 0..prints.len() {
        let k = refr.len().min(prints.len() - off);
        if k < 80 { break; }
        let mut sounds = 0usize;
        let mut agree = 0usize;
        for i in 0..k {
            let (a, b) = (prints[off + i], refr[i]);
            if a != 0 && b != 0 {
                sounds += 1;
                if (a ^ b).count_ones() <= 10 { agree += 1; }
            }
        }
        if sounds >= 60 && agree * 10 >= sounds * 9 { return Some(off); }
    }
    None
}

#[cfg(engine)]
#[derive(Default)]
struct MatchProgress {
    read: usize,
    carry: Vec<i16>,
    prints: Vec<u32>,
}

#[cfg(engine)]
#[derive(Default)]
struct LiveMatcher {
    progress: MatchProgress,
    pending: Option<std::sync::mpsc::Receiver<(MatchProgress, Option<usize>)>>,
}

#[cfg(engine)]
impl LiveMatcher {
    fn poll(&mut self, samples: &SampleBuf, reference: &std::sync::Arc<[u32]>) -> Option<usize> {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok((progress, found)) => {
                    self.progress = progress;
                    self.pending = None;
                    if found.is_some() { return found; }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.pending = None,
            }
        }
        if reference.len() < 80 || samples.len().saturating_sub(self.progress.read) < 8192 {
            return None;
        }
        let mut progress = std::mem::take(&mut self.progress);
        let from = progress.read;
        progress.read = samples.len();
        let shared = samples.snapshot();
        let reference = reference.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending = Some(rx);
        net::analysis(move || {
            feed_prints(&mut progress.carry, &mut progress.prints, &shared, from);
            let found = live_match(&progress.prints, &reference[..]);
            let _ = tx.send((progress, found));
        });
        None
    }
}

/// Samples per tap ring in the engine (both rings hold 8M samples; see jp.c TAP_CAP).
#[cfg(engine)]
const TAP_CAP: u64 = 8_000_000;

/// Pulls newly decoded tap samples into the head/tail segment buffers. A tap generation change
/// (seek/track, or a totals reset from a swapped backend) restarts the segments: only
/// contiguous audio from a segment's start counts. Offsets are anchored to the media PTS of
/// the first sample actually captured (`tap_pts` is the generation's first-sample PTS, so a
/// sample at ring index i is at `tap_pts + i/rate` — including samples discarded here).
#[cfg(engine)]
fn poll_tap(p: &mut Play) {
    if p.is_live() || p.is_past() { return; }
    let Some(v) = &p.video else { return };
    let (generation, total, total32, tap_pts) = v.tap_state();
    if generation != p.tap_gen || total < p.tap_from || total32 < p.tap32_from {
        // A seek discards the segment in progress — upload what was watched first (an intro
        // scrubbed past is otherwise lost: it only flushed on stop, or at a full 600s/360s).
        // Enqueue only: the new segment may recapture (the bg queue drops a shorter resend).
        enqueue_tap_segments(p, true);
        p.tap_gen = generation;
        p.tap_pts = tap_pts;
        // Preserve every sample from the new generation that still fits in the rings,
        // including early preroll decoded before the first UI poll.
        p.tap_from = total.saturating_sub(TAP_CAP);
        p.tap32_from = total32.saturating_sub(TAP_CAP);
        p.head_buf.clear();
        p.tail_buf.clear();
        p.tail_sent = 0;
        p.head32_buf.clear();
        p.tail32_buf.clear();
        p.pcm_head_sent = 0;
        p.pcm_tail_sent = 0;
        p.head_sent = 0;
        p.head_match = LiveMatcher::default();
        p.tail_match = LiveMatcher::default();
        p.tail_active = false;
        p.head_from = 0.0;
        p.head32_from = 0.0;
        if tap_pts >= 0.0 {
            p.head_from = tap_pts + p.tap_from as f64 / 8000.0;
            p.head32_from = tap_pts + p.tap32_from as f64 / 32000.0;
            // Gate on where capture actually starts (30 s in, the intro is already past).
            p.head_done = p.head_uploaded || p.head_from > 30.0;
            p.pcm_head_done = p.pcm_head_uploaded || p.head32_from > 30.0;
        }
        return;
    }
    if p.tap_pts < 0.0 {
        if tap_pts < 0.0 { return; }
        p.tap_pts = tap_pts;
        // Nothing was read yet (tap_from is still where the generation branch left it, 0 —
        // no samples exist before the first frame that sets tap_pts), so the buffers start
        // at tap_from/tap32_from within the generation. Same 30 s gate as above: this delayed
        // branch used to kill capture past 2 s while the generation branch allowed 30 s.
        p.head_from = tap_pts + p.tap_from as f64 / 8000.0;
        p.head32_from = tap_pts + p.tap32_from as f64 / 32000.0;
        p.head_done = p.head_uploaded || p.head_from > 30.0;
        p.pcm_head_done = p.pcm_head_uploaded || p.head32_from > 30.0;
    }
    let cur_pts = p.tap_pts + p.tap_from as f64 / 8000.0;
    if !p.tail_active && !p.tail_done && p.duration > 0.0 && cur_pts >= p.duration - 360.0 {
        p.tail_active = true;
        p.tail_from = cur_pts;
        p.tail32_from = p.tap_pts + p.tap32_from as f64 / 32000.0;
        p.tail_buf.clear();
        p.tail_sent = 0;
        p.tail32_buf.clear();
        p.tail_match = LiveMatcher::default();
    }
    // Ring overwrite: samples we haven't read yet were replaced in the ring (the app was
    // suspended while decoding ran on). The collected segments are discontinuous from here,
    // so flush what's valid, drop the buffers, and re-anchor at the first sample still held.
    let first8 = total.saturating_sub(TAP_CAP);
    let first32 = total32.saturating_sub(TAP_CAP);
    if p.tap_from < first8 || p.tap32_from < first32 {
        enqueue_tap_segments(p, true);
        if p.tap_from < first8 {
            let at = p.tap_pts + first8 as f64 / 8000.0;
            if !p.head_done && !p.head_uploaded {
                p.head_buf.clear(); p.head_match = LiveMatcher::default(); p.head_sent = 0; p.head_from = at; p.head_done = at > 30.0;
            }
            if p.tail_active && !p.tail_done {
                p.tail_buf.clear(); p.tail_sent = 0; p.tail_match = LiveMatcher::default(); p.tail_from = at;
            }
        }
        if p.tap32_from < first32 {
            let at = p.tap_pts + first32 as f64 / 32000.0;
            if !p.pcm_head_done && !p.pcm_head_uploaded {
                p.head32_buf.clear(); p.pcm_head_sent = 0; p.head32_from = at; p.pcm_head_done = at > 30.0;
            }
            if p.tail_active && !p.pcm_tail_done {
                p.tail32_buf.clear(); p.pcm_tail_sent = 0; p.tail32_from = at;
            }
        }
    }
    if total32 > p.tap32_from && p.pcm_head_done && (!p.tail_active || p.pcm_tail_done) {
        p.tap32_from = total32;
    }
    if total32 > p.tap32_from {
        let new32 = v.tap32_read(p.tap32_from.max(first32), (total32 - p.tap32_from.max(first32)) as usize);
        p.tap32_from = total32;
        if !p.pcm_head_done {
            let want = (600usize * 32000).saturating_sub(p.head32_buf.len());
            p.head32_buf.extend_from_slice(&new32[..want.min(new32.len())]);
            if p.head32_buf.len() >= 600 * 32000 {
                p.pcm_head_done = true;
                p.pcm_head_uploaded = true;
                let samples = std::mem::take(&mut p.head32_buf);
                submit_pcm_segment(p, true, true, Some(samples));
                p.pcm_head_sent = 0;
            } else if p.head32_buf.len() >= p.pcm_head_sent + 120 * 32000 {
                // Incremental: core's queue replaces a pending job for this key/head, and its
                // classifier stops once a range exists, so re-sending the growing head is cheap.
                if submit_pcm_segment(p, true, false, None) { p.pcm_head_sent = p.head32_buf.len(); }
            }
        }
        if p.tail_active && !p.pcm_tail_done {
            let want = (360usize * 32000).saturating_sub(p.tail32_buf.len());
            p.tail32_buf.extend_from_slice(&new32[..want.min(new32.len())]);
            if p.tail32_buf.len() >= 360 * 32000 {
                p.pcm_tail_done = true;
                let samples = std::mem::take(&mut p.tail32_buf);
                submit_pcm_segment(p, false, true, Some(samples));
                p.pcm_tail_sent = 0;
            } else if p.tail32_buf.len() >= p.pcm_tail_sent + 60 * 32000 {
                if submit_pcm_segment(p, false, false, None) { p.pcm_tail_sent = p.tail32_buf.len(); }
            }
        }
    }
    if total > p.tap_from && p.head_done && (!p.tail_active || p.tail_done) {
        p.tap_from = total;
    }
    if total > p.tap_from {
        let new = v.tap_read(p.tap_from.max(first8), (total - p.tap_from.max(first8)) as usize);
        p.tap_from = total;
        if !p.head_done {
            let want = (600usize * 8000).saturating_sub(p.head_buf.len());
            let take = &new[..want.min(new.len())];
            p.head_buf.extend_from_slice(take);
            if p.head_buf.len() >= 600 * 8000 {
                p.head_done = true;
                p.head_uploaded = true;
                submit_tap_segment(p, true, true);
            } else if p.head_buf.len() >= p.head_sent + 120 * 8000 {
                // Incremental partial head: already on core long before the full 600s, so a
                // seek (flushed in the generation branch) or quitting cannot lose the intro.
                if submit_tap_segment(p, true, false) { p.head_sent = p.head_buf.len(); }
            }
        }
        if p.tail_active && !p.tail_done {
            let want = (360usize * 8000).saturating_sub(p.tail_buf.len());
            let take = &new[..want.min(new.len())];
            p.tail_buf.extend_from_slice(take);
            if p.tail_buf.len() >= 360 * 8000 {
                p.tail_done = true;
                submit_tap_segment(p, false, true);
            } else if p.tail_buf.len() >= p.tail_sent + 60 * 8000 {
                if submit_tap_segment(p, false, false) { p.tail_sent = p.tail_buf.len(); }
            }
        }
    }
    // Match decoded samples off the UI thread. Each segment has at most one pending
    // job; resetting a segment drops its receiver so old results cannot cross a seek.
    if p.item.intro.is_none() {
        if let Some(off) = p.head_match.poll(&p.head_buf, &p.intro_ref) {
            let at = p.head_from + off as f64 * PRINT_STEP;
            p.item.intro = Some([at, at + p.intro_ref.len() as f64 * PRINT_STEP]);
        }
    }
    if p.item.credits.is_none() {
        if let Some(off) = p.tail_match.poll(&p.tail_buf, &p.credits_ref) {
            let at = p.tail_from + off as f64 * PRINT_STEP;
            p.item.credits = Some([at, at + p.credits_ref.len() as f64 * PRINT_STEP]);
        }
    }
}

fn save_position(handle: &AppHandle<State>, p: &mut Play, final_: bool) {
    if let Some(body) = position_body(p, false, final_) {
        let key = p.item.media_key.clone();
        let saved = p.last_saved;
        net::post_then(handle, "/api/position", body, move |s, result, _| {
            if result.is_err() {
                if let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key && p.last_saved == saved) {
                    p.last_saved = None;
                }
            }
        });
    }
}

/// Decodes a QR code from a packed luma frame (retrying inverted, for light-on-dark codes).
#[cfg(target_os = "android")]
fn decode_qr_gray(gray: &[u8], w: u32, h: u32) -> Option<String> {
    for invert in [false, true] {
        let bytes: Vec<u8> = if invert { gray.iter().map(|b| 255 - *b).collect() } else { gray.to_vec() };
        let Some(img) = image::GrayImage::from_raw(w, h, bytes) else { return None };
        let mut prep = rqrr::PreparedImage::prepare(img);
        for grid in prep.detect_grids() {
            if let Ok((_, text)) = grid.decode() {
                return Some(text);
            }
        }
    }
    None
}

/// One tick of the hold-Up-to-top-stop machine (see `TvUpHold`), shared by the normal
/// poll path and the stage-C diagnostic path in `poll_inner`. Returns true only when
/// the jump fired (the caller then marks its poll changed so the focus move commits).
/// Tracking reschedules exactly one wake at the threshold; after the jump (or a
/// cancel) it schedules nothing, so holding/releasing the key never leaves recurring
/// idle wakes behind.
fn up_hold_tick(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let blocked = !ui::tv_layout() || s.up_hold_blocked();
    // At-target, not merely on any nav stop: a first step landing on a different
    // tab (Settings Up → Library tab) must keep tracking to the threshold jump.
    let at_target = if !s.open.is_empty() {
        tx.focused() == Some("title-back")
    } else {
        tx.focused() == Some(State::dest_nav_key(s.dest).as_str())
    };
    let (next, action) = up_hold_poll_step(s.tv_up_hold, now, blocked, at_target);
    s.tv_up_hold = next;
    match action {
        UpHoldAction::Jump => {
            s.up_to_nav_pending = None;
            // Leaving the page for the nav bar ends any shelf-row excursion even
            // when the jump is direct (no hero gain): the next Down into the shelf
            // must count as a fresh entry and restore its remembered card.
            s.last_card_row = None;
            if !s.open.is_empty() {
                // Title/person page: the nav bar is not mounted there (ui.rs mounts
                // it only with no title open), so the jump lands on the page's own
                // top stop — its Back button — and takes the page fully to the top
                // itself (the focus-exit hook only instant-scrolls for nav stops).
                tx.focus_when_shown("title-back", true);
                scroll_page_top(tx, "page");
            } else {
                // Browse/Settings: focus to nav only — leaving the route for a nav
                // stop is exactly the ui.rs focus-within hook's cue to take the page
                // fully to the top (instant `scroll_to_y` there), so no second,
                // competing scroll is queued here. Live is hook-skipped (it owns its
                // axes), so its top reset is lib's (see `scroll_page_top`).
                tx.focus_when_shown(State::dest_nav_key(s.dest), true);
                if s.dest.is_live_page() {
                    scroll_page_top(tx, s.live.scroller());
                }
            }
            s.tv_dpad_at = Some(s.clock);
            tx.wake_after(std::time::Duration::from_millis(16));
            true
        }
        UpHoldAction::Cancel => false,
        UpHoldAction::None => {
            if let TvUpHold::Tracking { started, .. } = next {
                tx.wake_after(std::time::Duration::from_secs_f64((started + TV_UP_HOLD - now).max(0.0)));
            }
            false
        }
    }
}

/// `now` when it differs from what was kept, copied inside `copy` only then: poll runs on
/// every wake and frame, and the same focus key or artwork URL need not be copied each time.
fn changed_copy<'a>(kept: Option<&str>, now: Option<&'a str>, copy: impl FnOnce(&'a str) -> String) -> Option<Option<String>> {
    (kept != now).then(|| now.map(copy))
}

/// The search field's words when they differ from what was searched, copied only then: poll asks on every frame.
fn changed_query(searched: &str, typed: &str) -> Option<String> {
    let words = typed.trim();
    (words != searched).then(|| {
        #[cfg(test)]
        copy_watch::bump_query();
        words.to_owned()
    })
}

/// In tests, counts the copies `poll` makes of the focus key, the artwork URL and a live channel's key.
#[cfg(test)]
pub(crate) mod copy_watch {
    use std::cell::Cell;
    thread_local! {
        static FOCUS: Cell<usize> = const { Cell::new(0) };
        static ART: Cell<usize> = const { Cell::new(0) };
        static LIVE_KEY: Cell<usize> = const { Cell::new(0) };
        static QUERY: Cell<usize> = const { Cell::new(0) };
    }
    pub(crate) fn bump_focus() { FOCUS.with(|n| n.set(n.get() + 1)); }
    pub(crate) fn bump_art() { ART.with(|n| n.set(n.get() + 1)); }
    pub(crate) fn bump_live_key() { LIVE_KEY.with(|n| n.set(n.get() + 1)); }
    pub(crate) fn bump_query() { QUERY.with(|n| n.set(n.get() + 1)); }
    pub(crate) fn focus() -> usize { FOCUS.with(|c| c.get()) }
    pub(crate) fn art() -> usize { ART.with(|c| c.get()) }
    pub(crate) fn live_key() -> usize { LIVE_KEY.with(|c| c.get()) }
    pub(crate) fn query() -> usize { QUERY.with(|c| c.get()) }
    pub(crate) fn reset() { FOCUS.with(|n| n.set(0)); ART.with(|n| n.set(0)); LIVE_KEY.with(|n| n.set(0)); QUERY.with(|n| n.set(0)); }
}

#[cfg(all(test, not(any(windows, target_arch = "wasm32", target_os = "android"))))]
thread_local! {
    /// Counts glance threads this test thread actually spawned, apart from other tests' polls in parallel.
    pub(crate) static PC_GLANCE_SPAWNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The last glance thread this test thread spawned, for joining it.
    pub(crate) static PC_GLANCE_LAST: std::cell::RefCell<Option<std::thread::JoinHandle<()>>> = const { std::cell::RefCell::new(None) };
    /// Stands in for core's glance on this test thread's next glance, so a test drives the real thread.
    static PC_GLANCE_READ: std::cell::RefCell<Option<Box<dyn FnOnce() -> Option<serde_json::Value> + Send>>> = const { std::cell::RefCell::new(None) };
}

/// Gives the next glance this test thread starts a read of its own; without one core's `glance` is read.
#[cfg(all(test, not(any(windows, target_arch = "wasm32", target_os = "android"))))]
pub(crate) fn pc_glance_read_for_test(read: impl FnOnce() -> Option<serde_json::Value> + Send + 'static) {
    PC_GLANCE_READ.with(|r| *r.borrow_mut() = Some(Box::new(read)));
}

/// Takes the join handle of the last glance thread this test thread started.
#[cfg(all(test, not(any(windows, target_arch = "wasm32", target_os = "android"))))]
pub(crate) fn pc_glance_join_for_test() -> Option<std::thread::JoinHandle<()>> {
    PC_GLANCE_LAST.with(|h| h.borrow_mut().take())
}

#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
static PC_GLANCE_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Clears the running mark however its thread ends, a panic in the read included.
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
struct PcGlanceRunning;
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
impl PcGlanceRunning {
    fn take() -> Option<Self> {
        (!PC_GLANCE_RUNNING.swap(true, std::sync::atomic::Ordering::AcqRel)).then_some(Self)
    }
}
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
impl Drop for PcGlanceRunning {
    fn drop(&mut self) { PC_GLANCE_RUNNING.store(false, std::sync::atomic::Ordering::Release); }
}

/// Reads core's `glance` on a thread of its own, as Windows' tray does, and hands it to the app on its own thread.
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
fn pc_glance(handle: AppHandle<State>) {
    let Some(running) = PcGlanceRunning::take() else { return; };
    #[cfg(test)]
    let injected = PC_GLANCE_READ.with(|r| r.borrow_mut().take());
    let spawned = pc_glance_with(handle, move || {
        let _running = running;
        #[cfg(test)]
        if let Some(read) = injected { return read(); }
        jasktv_core::glance()
    });
    #[cfg(test)]
    if let Some(join) = spawned {
        PC_GLANCE_SPAWNS.with(|c| c.set(c.get() + 1));
        PC_GLANCE_LAST.with(|h| *h.borrow_mut() = Some(join));
    }
    #[cfg(not(test))]
    let _ = spawned;
}

/// The same over a supplied read. `update_if` keeps an unchanged glance from rebuilding the view or redrawing.
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
fn pc_glance_with(handle: AppHandle<State>, read: impl FnOnce() -> Option<serde_json::Value> + Send + 'static) -> Option<std::thread::JoinHandle<()>> {
    let spawned = std::thread::Builder::new().name("pc-glance".into()).spawn(move || {
        let g = read();
        handle.update_if(move |s: &mut State, _| s.pc_came(g));
    });
    spawned.ok()
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.enter();
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    let own = demo::still();
    #[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
    let own = true;
    let full = own && ui::mac() && s.mac_film(tx);
    // Astra P0 trace wrap (inert unless enabled): brackets every poll return path.
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    {
        demo::playing(s.play.is_some());
        if demo::quiet() { return poll_scene(s, now, tx) || full; }
    }
    crate::trace::poll_begin();
    #[cfg(target_os = "macos")]
    let full = s.poll_mac_buttons(now, tx) || full;
    let changed = poll_inner(s, now, tx) || full;
    crate::trace::poll_end(changed);
    changed
}

/// Takes up what's typed in the search field at once. What the app holds is matched on the letter itself, core is asked for
/// films and shows right away, and for the rest (games, channels, people) after a pause in typing.
fn poll_search(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.keep_tv_search();
    let mut changed = false;
    if let Some(q) = changed_query(&s.searched, &s.query.text) {
        // The filters picked stay while the words are changed.
        if !q.is_empty() && !ui::on_tv() && !s.search_open { s.begin_search(); }
        s.searched = q.clone();
        s.images.on_route_change();
        s.search_generation = s.search_generation.wrapping_add(1);
        (s.search_due, s.search_waits, s.search_whole) = (None, 0, false);
        net::cancel_search();
        // What the last words found stays up until these have something, rather than an empty page at every letter.
        if q.is_empty() {
            s.results = None;
            s.found = Found::default();
            s.bump_listing_rev();
        } else {
            let held = held::at_once(s, &q);
            if !held.is_empty() { s.results = Some(held); s.bump_listing_rev(); }
        }
        // A new search leaves any open title page (and its show overview) behind.
        s.dismiss_show_sources();
        if !q.is_empty() {
            s.open.clear();
            s.search_due = Some(now + 0.2);
            let generation = s.search_generation;
            net::get(&s.handle, &format!("/api/search/titles?q={}", enc(&q)), move |s: &mut State, r: Result<Found, String>, _| {
                if s.search_generation == generation { s.take_titles(r); }
            });
        } else if s.dest.is_live_page() { s.open.clear(); }
        // Search state just changed: an engaged search holds the TV bar at full
        // opacity, a cleared one lets its scroll dim apply again (desktop title fade
        // is scroll-only; phone never dims).
        s.sync_desktop_header();
        changed = true;
    }
    if let Some(due) = s.search_due {
        if now >= due {
            s.search_due = None;
            let generation = s.search_generation;
            net::get(&s.handle, &format!("/api/search/all?q={}", enc(&s.searched)), move |s: &mut State, r: Result<Found, String>, _| {
                if s.search_generation != generation { return; }
                // Not "nothing matches": it wasn't looked for. Again in a moment.
                let Ok(found) = r else { s.search_due = Some(s.clock + 3.0); return };
                s.take_found(found);
                if s.search_waits > 1 { return; }
                // It may go by another name, which core has to ask TMDB for. What has that name goes before the guesses.
                if s.found.guessed {
                    net::get(&s.handle, &format!("/api/search/named?q={}", enc(&s.searched)), move |s: &mut State, r: Result<Vec<Card>, String>, _| {
                        let Some(mut named) = r.ok().filter(|n| s.search_generation == generation && !n.is_empty()) else { return };
                        let guesses = s.results.take().unwrap_or_default();
                        named.extend(guesses.into_iter().filter(|g| !named.iter().any(|n| n.key == g.key)).collect::<Vec<_>>());
                        s.results = Some(named);
                        s.bump_listing_rev();
                    });
                }
                // Over the internet, so after what is here.
                net::get(&s.handle, &format!("/api/search/people?q={}", enc(&s.searched)), move |s: &mut State, r: Result<Vec<Person>, String>, _| {
                    if s.search_generation == generation { s.found.people = r.unwrap_or_default(); }
                });
            });
        } else {
            tx.wake_after(std::time::Duration::from_secs_f64(due - now));
        }
    }
    changed
}

impl State {
    /// The whole answer for what is typed is there.
    #[cfg(linked)]
    pub(crate) fn found_all(&self) -> bool { self.search_whole && self.searched == self.query.text.trim() }

    /// Core's films and shows for what is typed (`/api/search/titles`), before the rest of the search.
    fn take_titles(&mut self, r: Result<Found, String>) {
        // The whole answer has these and perhaps more, and says itself when there are none.
        if self.search_whole { return; }
        let Ok(found) = r else { return };
        // Another kind goes over the films and shows, or none of those has the words: no waiting for a pause in typing.
        if found.titles.is_empty() || found.guessed || found.order.first().is_some_and(|k| k != "titles") { self.search_due = self.search_due.map(|due| due.min(self.clock)); }
        // Until it's known whether anything else has these words, what was there stays.
        if found.titles.is_empty() { return; }
        self.search_weights = found.titles.iter().map(|c| c.key.clone()).zip(found.weights).collect();
        self.results = Some(found.titles);
        // Where the games and channels will go, so that these stay where they are when those come.
        if !found.order.is_empty() { self.found.order = found.order; }
        self.bump_listing_rev();
    }

    /// Everything core found for what is typed (`/api/search/all`).
    fn take_found(&mut self, mut found: Found) {
        // Asked again only for the channels: the titles are here, and may have been added to.
        let titles = std::mem::take(&mut found.titles);
        // Mostly they're the ones that are up already, which needn't be laid out again.
        let same = self.results.as_ref().is_some_and(|r| r.len() == titles.len() && r.iter().zip(&titles).all(|(a, b)| a.key == b.key));
        if (self.search_waits == 0 || self.results.is_none()) && !same { self.results = Some(titles); }
        self.search_whole = true;
        found.people = std::mem::take(&mut self.found.people);
        self.found = found;
        self.bump_listing_rev();
        // Asked again until they're sorted, but not for ever: a list may not come.
        if self.found.sorting && self.search_waits < 20 { self.search_waits += 1; self.search_due = Some(self.clock + 1.5); }
    }
}

/// `poll_inner` for a scene of the website's that is only watched (demo.rs): its pictures, what Live TV shows, and its film.
/// There is no account, server, download or held button to look after, so when nothing moves nothing wakes it.
#[cfg(all(target_arch = "wasm32", feature = "demo"))]
fn poll_scene(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.clock = now;
    // Asked once: the page always gives the same answer.
    if s.account_at < 0.0 { s.account_at = now; s.check_account(); }
    s.images.prune(now);
    s.images.reconcile_visible(&s.handle);
    if let Some(d) = s.images.retry_due(&s.handle) { tx.wake_after(d); }
    let mut changed = s.images.take_decode_ready();
    changed |= up_hold_tick(s, now, tx);
    if s.images.redraw_due(now, None, tx) { changed = true; tx.animated(); }
    if let Some(d) = pending_decode_wake(s.images.needs_decode_wake()) { tx.wake_after(d); }
    s.prev_open_len = s.open.len();
    let focus = tx.focused().map(str::to_owned);
    if focus != s.last_focus_key { s.last_focus_key = focus; s.sync_tv_bar_opacity(); }
    if s.dest.is_live_page() && s.play.is_none() { changed |= s.poll_live(tx); }
    changed |= poll_search(s, now, tx);
    // Another screen's remote works here, though the browser has its keyboard elsewhere.
    if devices::linked() { s.devices.focused = true; devices::poll(s, tx); }
    let Some(p) = &mut s.play else { return changed };
    match p.player.as_ref().map(|pl| pl.state()) {
        Some(rune::PlayerState::Playing | rune::PlayerState::Ready) => { p.opened = true; p.previous = None; }
        Some(rune::PlayerState::Failed(_)) if p.error.is_none() => p.error = Some(crate::t!("This didn't play.").into()),
        _ => {}
    }
    let playing = p.playing();
    let shown = p.controls_shown(now, playing);
    if shown != p.was_shown { p.was_shown = shown; changed = true; tx.animated(); }
    let drawn = p.opened.then(|| ((p.time() * 2.0) as i64, playing as i64));
    if drawn != p.drawn { p.drawn = drawn; changed = true; }
    if playing || (!p.opened && p.error.is_none()) { tx.wake_after(std::time::Duration::from_millis(if playing { 500 } else { 50 })); }
    changed
}

/// Whether Stream info asks core about a torrent for this key: a torrent, or an add-on stream that may have fallen back to one.
#[cfg(engine)]
fn torrent_stats_key(key: &str) -> bool {
    key.starts_with("tor|") || key.starts_with("add|")
}

/// Whether it is time for the next torrent figure ask: panel open, at most once a second, never overlapping.
#[cfg(engine)]
fn torrent_stats_due(open: bool, key: &str, pending: bool, since: f64) -> bool {
    open && torrent_stats_key(key) && !pending && since >= 1.0
}

fn poll_inner(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    // Diagnostic stages A-D/F/G: poll frozen (no account/home/server/image/device/wave timers);
    // render, focus and scroll still work through Rune's input paths. E and H poll normally.
    if matches!(stage(), 'a' | 'b' | 'c' | 'd' | 'f' | 'g') {
        s.clock = now;
        // Stage C only (the credential-free static fixture): still tick the hold-Up
        // machine, so the gesture can be exercised on desktop (`JASKTV_STAGE=c`
        // with the TV layout) with no server/account. Nothing else thaws: no
        // timers, loads, smtc or volume writes run, and stages A/B/D/F/G keep the
        // exact freeze above. The tick schedules only its threshold wake while
        // tracking and nothing after the jump/cancel, and returns true only when
        // the jump fired, so the frozen poll otherwise stays frame-idle.
        if stage_ticks_up_hold(stage()) { return up_hold_tick(s, now, tx); }
        // Stage D loads artwork, which shows through this.
        return s.images.redraw_due(now, s.tv_last_move.map(|at| at.elapsed().as_secs_f64()), tx);
    }
    // Publish playback to the Windows media session (no-op elsewhere / with nothing playing).
    smtc::sync(s);
    s.poll_updates(now);
    #[cfg(target_os = "android")]
    outside::polled(s);
    // Persist volume changes (slider, keys), coalesced to at most once a second while they move:
    // a drag fires this every poll, and writing the whole prefs file at that rate is UI-thread
    // disk I/O. `flush_volume` (play/stop/quit) writes a still-pending value immediately.
    if let Some(p) = &s.play {
        if p.volume != s.prefs.volume && now - s.volume_saved_at >= 1.0 {
            s.prefs.volume = p.volume;
            s.prefs.save();
            s.volume_saved_at = now;
        }
    }
    s.clock = now;
    // What played is over, however it ended.
    if s.small && s.play.is_none() { s.set_small(false, tx); }
    // A fresh play (or episode/source switch, which closed its sheet) lands keyboard focus
    // on the player's pause button, mounted for the initial shown grace period.
    if s.play_focus_pending && s.play.is_some() {
        s.play_focus_pending = false;
        // On a TV a clash card's Let it record owns the remote's focus; do not pull it back to Pause on the next poll.
        let clash_holds_focus = ui::tv_layout() && (s.rec.clash().is_some() || s.rec.ask.is_some());
        if (ui::tv_layout() || tx.focus_visible()) && !clash_holds_focus {
            tx.focus_when_shown("pause", true);
        }
    }
    // A Quick Connect code is asked about while its form is open; a watch-history code on its interval, never faster.
    let mut quick = None;
    if let Some((kind, v)) = s.server_pending.as_ref() {
        let waiting = v["code"].is_string();
        let shown = s.dest == Dest::Settings || matches!(s.setup, Some(ui::setup::Step::Server(k2)) if k2 == *kind);
        if waiting && shown { quick = Some(*kind); }
    }
    if !s.server_busy && now >= s.server_check_at {
        if let Some(kind) = quick { s.server_action_for(kind, "quick-check", None); }
    }
    if quick.is_some() { tx.wake_after(std::time::Duration::from_secs(4)); }
    let pending_service = s.dest == Dest::Settings && !s.integration_busy && s.integration_pending.as_ref().is_some_and(|p| p["code"].is_string());
    if pending_service {
        if now >= s.integration_poll_at {
            let service = if s.integration_pending.as_ref().and_then(|p| p["service"].as_str()) == Some("simkl") { "simkl" } else { "trakt" };
            s.integration_action(service, "poll");
        }
        tx.wake_after(std::time::Duration::from_secs_f64((s.integration_poll_at - now).max(1.0).min(60.0)));
    }
    s.images.prune(now);
    s.images.reconcile_visible(&s.handle);
    if startup::open() && s.library.is_some() && s.images.all_shown() { startup::whole(); }
    if let Some(d) = s.images.retry_due(&s.handle) { tx.wake_after(d); }
    // A fallback-substituted candidate that finished decoding since the last build:
    // folded into `changed` below so this poll rebuilds and publishes the new image.
    let mut art_ready_changed = s.images.take_decode_ready();
    if s.images.redraw_due(now, s.tv_last_move.map(|at| at.elapsed().as_secs_f64()), tx) {
        art_ready_changed = true;
        tx.animated();
    }
    if let Some(d) = pending_decode_wake(s.images.needs_decode_wake()) { tx.wake_after(d); }
    // Returning from a title page: restore the scroll saved for this destination/scope —
    // unless `back()` just queued origin-card reveals, which position the page at the
    // card itself (row path + bare key) and must not be overridden by the stale saved
    // offset. The flag is consumed here exactly once and only within its grace window.
    let back_reveal_suppress = s.back_reveal_at.take().is_some_and(|at| up_flag_fresh(at, now));
    if !back_reveal_suppress && s.open.len() < s.prev_open_len && s.open.is_empty() && s.search_closed() {
        let y = if s.personal_collection.is_some() { s.personal_scroll } else { s.page_scroll[s.scroll_slot()] };
        if y > 0.0 { tx.scroll_to_y("page", y); }
    }
    s.prev_open_len = s.open.len();
    #[cfg(linked)]
    if devices::linked() { devices::poll(s, tx); }
    let mut changed_stats = false;
    // Closed Stream info lets go of a torrent's figures at once, so they don't feed the next sample or opening.
    if let Some(p) = &mut s.play {
        if !p.stats_open_active() { p.stream.torrent = None; }
    }
    #[cfg(engine)]
    if let Some(p) = &mut s.play {
        let filled = p.drawn_filled.get();
        if p.told_filled.unwrap_or(p.fill) != filled { p.told_filled = Some(filled); if let Some(v) = &p.video { v.set_fill(filled); } }
        if now - p.stream.at >= 1.0 {
            if net::embedded() && p.video.is_some() { jasktv_core::note_playback(); }
            if let Some(r) = p.video.as_ref().and_then(|v| v.reading()) { sample(&mut p.stream, r, now, p.duration); }
            if p.stats_open_active() { changed_stats = true; }
            // Ten seconds in, its size and rate are known: kept, for the list of streams.
            // One that only drew its first picture hasn't played.
            if p.opened && p.has_played && !p.stream_noted && p.stream.drops.len() >= 10 {
                if let (Some(key), Some(badge)) = (p.item.media_key.strip_prefix("live|"), p.video.as_ref().and_then(|v| v.badge())) {
                    p.stream_noted = true;
                    net::post("/api/live/seen", serde_json::json!({ "key": key, "ok": true, "badge": badge, "kbps": (p.stream.bitrate / 1000.0) as i64 }).to_string());
                    p.kept_at = now;
                }
            }
            // How it goes on: minutes of it, and how often it stopped. What keeps stopping is tried after what doesn't.
            if p.is_live() && p.opened {
                let stalled = p.stalled();
                if stalled && !p.was_stalled { p.stops += 1; }
                p.was_stalled = stalled;
                if p.stream_noted && p.nothing.is_empty() && p.error.is_none() && p.kept_at > 0.0 && now - p.kept_at >= 150.0 {
                    if let Some(key) = p.item.media_key.strip_prefix("live|") {
                        net::post("/api/live/seen", serde_json::json!({ "key": key, "ok": true, "kbps": (p.stream.bitrate / 1000.0) as i64, "mins": (now - p.kept_at) / 60.0, "stalls": p.stops }).to_string());
                    }
                    (p.kept_at, p.stops) = (now, 0);
                }
            }
        }
    }
    #[cfg(engine)]
    {
        let ask = s.play.as_ref().filter(|p| {
            torrent_stats_due(p.stats_open_active(), &p.item.media_key, p.stream.torrent_pending, now - p.stream.torrent_at)
        }).map(|p| p.item.media_key.clone());
        if let Some(key) = ask {
            if let Some(p) = s.play.as_mut() { p.stream.torrent_at = now; p.stream.torrent_pending = true; }
            let handle = s.handle.clone();
            let asked = key.clone();
            let path = format!("/api/torrent/stats?k={}", enc(&key));
            net::get(&handle, &path, move |s: &mut State, r: Result<TorrentStats, String>, _| {
                let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == asked) else { return; };
                p.stream.torrent_pending = false;
                if !p.stats_open_active() { p.stream.torrent = None; return; }
                match r {
                    Ok(t) if t.found => {
                        if let Some(speed) = t.speed { p.stream.download = (speed.max(0.0) * 8.0) as f32; }
                        p.stream.torrent = Some(t);
                    }
                    Ok(_) => p.stream.torrent = None,
                    Err(_) => {}
                }
            });
        }
    }
    s.drop_stray_streams();
    if let Some((at, _)) = s.sleep {
        if now >= at {
            s.sleep = None;
            if s.play.as_ref().is_some_and(|p| p.playing()) { s.toggle_player(); }
            if let Some(p) = &mut s.play { p.shown_until = now + 3.0; }
        } else if s.play.is_some() { tx.wake_after(std::time::Duration::from_secs(30)); }
    }
    let mut controls_changed = false;
    if let Some(p) = &mut s.play {
        // Focus pin: while D-pad focus rests on a transport control the controls
        // stay mounted (a pointer's 3s `shown_until` expiry must not unmount the
        // focused button). An explicit Back-hide (`tv_controls_hidden`) wins.
        // Hidden steady state is untouched: no transport focus exists there.
        if ui::tv_layout() && !p.tv_controls_hidden && player_focus_keeps_controls(tx.focused()) {
            p.controls_pinned = true;
        }
        let shown = p.controls_shown(now, p.playing());
        if shown != p.was_shown { p.was_shown = shown; controls_changed = true; tx.animated(); }
    }
    if s.play.is_some() {
        s.hover = None;
        s.titles.clear();
    } else if s.hover.as_ref().is_some_and(|(due, _)| now >= *due) {
        if let Some((_, card)) = s.hover.take() { s.title((*card).clone()); }
    }
    if s.account.is_some() && now >= s.server_due { s.check_servers(); }
    // `poll_live` runs unconditionally (under its usual guards) before the controls
    // flag is folded in, so its side effects happen even when a controls transition
    // alone already marks the poll changed — `controls_changed || ...poll_live...`
    // would short-circuit and skip it.
    let live_page_changed = s.dest.is_live_page() && s.play.is_none() && s.poll_live(tx);
    let mut changed = controls_changed || live_page_changed || art_ready_changed;
    changed |= s.poll_reminders(tx);
    changed |= s.poll_preview(tx);
    // TV focus ticks: a D-pad move that actually changes the focused key plays the nav tick.
    let focus = changed_copy(s.last_focus_key.as_deref(), tx.focused(), |k| {
        #[cfg(test)]
        crate::copy_watch::bump_focus();
        k.to_owned()
    });
    crate::trace::note_focus(match &focus { Some(f) => f.as_deref(), None => s.last_focus_key.as_deref() });
    if let Some(focus) = focus {
        let prev_focus = s.last_focus_key.take();
        s.last_focus_key = focus;
        // TV: the waves stir on an actual focus change here, not on every raw key (see
        // `on_key`, which no longer stirs on TV) — repeats and edge no-ops move nothing.
        if ui::tv_layout() && s.play.is_none() { s.stir(tx); }
        // TV: focus moving onto/off the nav bar re-syncs the TV bar dim (`last_focus_key`
        // was just updated above, so landing on a `nav-` stop restores the bar to full
        // opacity and leaving it dims again — see `sync_tv_bar_opacity`); phone is a no-op.
        s.sync_tv_bar_opacity();
        // Page-top on an ordinary browse exit to the nav bar is owned by the route's
        // `chain_on_focus_within_change` hook in ui.rs (one instant scroll to 0 per
        // exit); lib deliberately does not scroll there too. The two crossings the hook
        // does not cover — landing on a title page's Back stop, and Live's nav
        // landings (hook-skipped) — scroll here instead when an accepted Up is in
        // flight (`up_crossing_top`); programmatic landings never set the flag.
        // The hold-Up state machine is likewise not disturbed by focus changes:
        // `Tracking` survives its own first step, and a fired `Jumped` latch
        // survives until key-up or an explicit cancel — clearing it here let a
        // stray landing re-arm row-by-row repeats while the key was still held.
        if let Some(set_at) = s.up_to_nav_pending.take() {
            // Expired intents (an edge no-op Up produced no focus change to consume
            // it) never scroll: only a crossing observed within the grace window does.
            let live = s.dest.is_live_page().then(|| s.live.scroller());
            if up_flag_fresh(set_at, now)
                && let Some(scroller) = up_crossing_top(prev_focus.as_deref(), s.last_focus_key.as_deref(), true, live) {
                scroll_page_top(tx, scroller);
                changed = true;
            }
        }
        // Focus moved off a pending keyboard hold: cancel it so its ring and long-press die
        // with the target. A hold that already fired keeps `tv_ok_down` until its key-up
        // consumes it (opening the menu legitimately moves focus into the menu), and a
        // pointer hold keeps its ring (keyboard focus is not the pointer's target).
        if !s.tv_long_fired && s.tv_ok_down.as_ref().is_some_and(|(_, k)| s.last_focus_key.as_deref() != Some(k.as_str())) {
            // Latch like the arrow gate: repeats of the still-held OK must not re-arm a
            // hold on the newly focused control; the release is swallowed in `on_key_up`.
            s.tv_long_fired = true;
            s.tv_ok_down = None;
            if s.tv_pointer_hold.is_none() { s.tv_hold_ring = None; }
        }
        if ui::tv_layout() && s.tv_dpad_at.is_some_and(|t| now - t < 0.5) {
            s.tv_dpad_at = None;
            play_tv_sound(s, sound::NAV);
        }
    }
    // Title/person entry upgrade: focus landed on the entry stop immediately at
    // entry; once page data lands (Play/bio mounts) and nothing was touched since,
    // move to the route's sensible default. Any other outcome (route left,
    // expired window, touched, focus already elsewhere) just clears the record.
    if let Some(at) = s.title_entry_at {
        let ready = match s.open.last() {
            Some(o) if o.person.is_some() => o.person.as_ref().is_some_and(|(_, p)| p.is_some()),
            Some(o) => o.page.as_ref().is_some_and(|p| !p.waits_for("files")),
            None => false,
        };
        let stop = title_entry_stop_key(s);
        if title_entry_upgrade(Some(at), s.title_entry_touched, tx.focused(), &stop, ready, now) {
            s.title_entry_at = None;
            tx.focus_when_shown(s.player_exit_key(), true);
            changed = true;
        } else if s.open.is_empty() || s.title_entry_touched
            || now - at > TITLE_FOCUS_UPGRADE_SECS || now < at
            || tx.focused().is_some_and(|f| f != stop) {
            s.title_entry_at = None;
        }
    }
    // A browsing D-pad marker that no focus change consumed promptly is stale (the arrow was
    // clamped at an edge or the move missed): drop it so a later unrelated focus change
    // cannot tick. Runs after the tick check above, and only while browsing.
    if s.play.is_none() && s.tv_dpad_at.is_some_and(|t| now - t >= 0.08) {
        s.tv_dpad_at = None;
    }
    // Holding Up in TV browsing jumps once to the top stop (nav bar, or a title
    // page's Back button) and the top of the page at `TV_UP_HOLD` — see
    // `up_hold_tick` for the tick itself and `up_hold_blocked` for what blocks it.
    if up_hold_tick(s, now, tx) { changed = true; }
    // Hold-to-open: a keyboard OK hold (TV) or a pointer hold (any layout) advances
    // `tv_hold_ring` at ~60 Hz and, at ~550 ms, opens the held target's context menu while
    // the hold is still down. The ring dies on release, on firing, on focus moving off the
    // held control, and on arrow movement (the arrow gate cancels the pending holds there).
    // Snapshot the ring anchor: poll's return gates Rune's rebuild, so any ring appear /
    // disappear / re-anchor, menu or fired transition below MUST mark `changed` or the ring
    // and menu only appear at key release (verified live) — compares after the block.
    // Progress ticks themselves only publish `tv_hold_progress` (live rotation), no rebuild.
    let hold_anchor_before = s.tv_hold_ring.clone();
    let ctx_before = s.tv_context.is_some();
    let fired_before = s.tv_long_fired;
    if s.play.is_some() {
        s.tv_hold_ring = None;
    } else if let Some((key, started)) = s.tv_pointer_hold.clone() {
        let elapsed = (now - started).max(0.0);
        if elapsed >= 0.55 && !s.tv_long_fired {
            let matches = s.tv_focus_ctx.as_ref().is_some_and(|ctx| ctx.key == key);
            if matches && s.tv_context.is_none() && !s.tv_typing() && s.pin_entry.is_none() && !s.asking()
                && s.menu.is_none() && !s.downloads_open && !s.open.last().is_some_and(|o| o.sources.is_some()) {
                if s.open_tv_context_menu() { play_tv_sound(s, sound::NAV); }
            }
            s.tv_long_fired = true;
            s.tv_hold_ring = None;
        } else if s.tv_long_fired {
            s.tv_hold_ring = None;
        } else if elapsed >= TV_POINTER_HOLD_RING_AT {
            // Shown only past the pointer display threshold so ordinary desktop/phone
            // clicks (80-150ms) never flash a ring; the action threshold stays 0.55s.
            s.set_hold_progress((elapsed / 0.55) as f32);
            s.tv_hold_ring = Some(key);
        } else {
            s.tv_hold_ring = None;
        }
        if !s.tv_long_fired { tx.wake_after(std::time::Duration::from_millis(16)); }
    } else if ui::tv_layout() && !s.tv_long_fired {
        if let Some((started, key)) = s.tv_ok_down.clone() {
            let due = started + 0.55;
            if now >= due {
                if tx.focused() == Some(key.as_str()) && !s.tv_typing() {
                    if s.open_held(tx) { play_tv_sound(s, sound::NAV); changed = true; }
                }
                s.tv_long_fired = true;
                s.tv_hold_ring = None;
            } else if now - started >= TV_OK_HOLD_RING_AT {
                // Display threshold only (action stays at 0.55s): short OK presses don't flash.
                s.set_hold_progress(((now - started) / 0.55) as f32);
                s.tv_hold_ring = Some(key);
            } else {
                s.tv_hold_ring = None;
            }
            tx.wake_after(std::time::Duration::from_millis(16));
        } else {
            s.tv_hold_ring = None;
        }
    } else if s.tv_pointer_hold.is_none() && s.tv_ok_down.is_none() {
        s.tv_hold_ring = None;
    }
    // Phase transitions only (ring appear/disappear/re-anchor, fired, menu opened) dirty
    // the view, so the ring mounts/unmounts and the context menu mounts (with its ctx-0
    // autofocus) in this same update, while the key/pointer is still down. Progress ticks
    // between transitions publish only the live rotation above — the ring still redraws at
    // ~60 Hz, but with no Discovery/page rebuild. Below the display thresholds the ring
    // stays None and nothing changes, so short taps/clicks cost no rebuilds; the 16 ms
    // wakes above keep polling (and publishing progress) through the hold.
    if hold_anchor_before != s.tv_hold_ring || ctx_before != s.tv_context.is_some() || fired_before != s.tv_long_fired {
        changed = true;
    }
    // Context-menu close: restore focus to the originating card/episode (the trigger key),
    // once, unless a route change dropped the attached context or another modal took over.
    // (Keyboard/pointer scores this against Rune's own modal restore, which can otherwise
    // leave focus on the first menu action; the trigger is the same target either way.)
    if s.tv_context.is_none() && s.play.is_none() {
        if let Some(key) = s.tv_context_restore.take() {
            let still_trigger = s.tv_focus_ctx.as_ref().is_some_and(|c| c.key == key);
            let modal_open = s.menu.is_some() || s.files_open() || s.downloads_open || s.syncing_open || s.pin_entry.is_some() || s.asking() || s.tv_typing()
                || s.open.last().is_some_and(|o| o.sources.is_some()) || s.show_sources_open || s.show_season_download_open;
            #[cfg(linked)]
            let modal_open = modal_open || s.devices.covers();
            if still_trigger && !modal_open {
                tx.focus_when_shown(key, true);
                changed = true;
            }
        }
    }
    // Sign-in and Home: retry quickly during the first seconds (the embedded core is still building or
    // loading its catalogue), then every 3 s until signed in with a Home that has something (the phone
    // may approve at any moment; core may still be copying lists), else every 30.
    // Signed out with no playlists there is nothing to fill in: stop the 3 s wake (Settings still works).
    // Post-sign-in catch-up (see `account_sync_until`): the window keeps the 3 s
    // cadence and the re-asks below until the account's playlists, a ready home
    // and the library have landed (or the deadline passes) — the transition-time
    // loads alone raced core's first account catch-up and provider copy.
    let mut syncing = s.account_sync_until > now;
    if syncing {
        let home_ready = s.dest.home().map_or(true, |i| {
            s.homes[i]
                .as_ref()
                .is_some_and(|h| h.catalogue_ready && (!h.all.is_empty() || !h.shelves.is_empty()))
        });
        if account_sync_settled(
            s.in_account(),
            s.playlists.as_ref().is_some_and(|p| !p.is_empty()),
            home_ready,
            s.library.is_some(),
        ) {
            s.account_sync_until = 0.0;
            syncing = false;
        }
    }
    let no_playlists_no_account = !s.in_account() && s.playlists.as_ref().is_some_and(|p| p.is_empty());
    // Only the current destination's home counts as stale/missing: the other home's cached
    // copy refreshes on `select()` to it, so waiting on (and re-asking) both homes at
    // startup just saturated core/network before the first screen could settle.
    let stale = s.stale_library || s.dest.home().is_some_and(|i| s.stale_homes[i]);
    // Keep the pairing code fresh while the sign-in page is open: the core mints a new code
    // when one expires, and this poll brings it to the page within a few seconds.
    let pairing_wait = s.shows_code();
    let waiting = syncing || stale || s.account.is_none() || pairing_wait || (s.dest.home().is_some_and(|i| s.scope[i] == 1 && s.server_media_pending(i)))
        || (!no_playlists_no_account && s.dest.home().is_some_and(|i| s.homes[i].as_ref().is_none_or(|h| !h.catalogue_ready && h.all.is_empty() && h.shelves.is_empty())));
    let every = if waiting { if now < 10.0 || (s.syncing.settling && !s.syncing.late) { 0.5 } else { 3.0 } } else { 30.0 };
    // A wake of its own: nothing else may redraw an empty Home.
    if waiting { tx.wake_after(std::time::Duration::from_secs_f64(every)); }
    if s.play.is_none() && s.account.is_some() {
        let soon = syncing || s.syncing.busy() || s.syncing_open || s.just_joined && s.syncing.bare.is_none();
        let every = if soon { 1.0 } else { 15.0 };
        if !s.syncing_asked && now - s.syncing_at >= every { s.load_syncing(now); }
        if soon { tx.wake_after(std::time::Duration::from_secs_f64(every)); }
    }
    s.follow_phone_form(now, tx);
    #[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
    { changed |= s.follow_pc(now, tx); }
    // How much of a playlist just added is here.
    if s.setup == Some(ui::setup::Step::Added(ui::setup::Added::Playlist)) {
        if now - s.playlists_at >= 1.0 { s.playlists_at = now; s.load_playlists(); }
        tx.wake_after(std::time::Duration::from_secs(1));
    }
    // A sign-in nobody answered goes when the other device has stopped waiting.
    if let Some(left) = s.asks.first().map(|a| (a.until - net::wall_ms() as f64) / 1000.0) {
        if left <= 0.0 { s.asks.remove(0); } else { tx.wake_after(std::time::Duration::from_secs_f64(left.min(600.0) + 0.1)); }
    }
    if s.manage.note.is_some() { s.said(now, tx); }
    let on_page = |p| s.dest == Dest::Settings && s.settings_page == Some(p);
    if on_page(ui::settings::Page::Library) || s.dest == Dest::Library && s.keeps_library() { s.follow_library(now, tx); }
    else if on_page(ui::settings::Page::Server) && s.keeps_library() { s.follow_server(now, tx); }
    if now - s.account_at > every {
        s.account_at = now;
        s.check_account();
        // Home again while it isn't there (core may still be fetching the account's playlists), or
        // while showing startup's cached copy so the live one replaces it once the catalogue is ready.
        // While waiting (the fast 0.5-3 s ticks) only re-ask the library/owned payloads when
        // missing or still showing the cached copy — re-asking live ones every tick spammed
        // core at startup; at the settled 30 s cadence they refresh as before. On Settings
        // neither is displayed, so skip both there (select() reloads on the way back out);
        // each redundant answer landing also rebuilt the open page mid-scroll.
        if s.play.is_none() {
            if syncing {
                // Re-ask the account's lists/settings at the waiting cadence
                // while the catch-up window is open (see above): the loads fired
                // at the transition can predate core's catch-up. Settings keys
                // skip the Settings page itself (select() reloads there; a
                // reload applies enrolled values over an in-progress key edit).
                s.load_playlists();
                if s.dest != Dest::Settings { s.load_settings_keys(); }
            }
            if s.dest != Dest::Settings {
                if !s.watchlist_pending && !s.removing_watching && (s.library.is_none() || s.stale_library || !waiting || syncing) { s.load_library(); }
                // Owned follows the library's retries (Home falls back to the library's own
                // list meanwhile) and the settled cadence, not every waiting tick.
                if !waiting || (s.server_owned.is_none() && (s.library.is_none() || s.stale_library)) { s.load_owned(); }
            }
            for i in 0..2 {
                if s.dest.home() == Some(i)
                    && (s.stale_homes[i] || s.homes[i].as_ref().is_none_or(|h| !h.catalogue_ready && h.all.is_empty() && h.shelves.is_empty()))
                    && !home_poll_in_flight(s.home_in_flight[i], s.account_epoch, now)
                {
                    s.load_home(i, now);
                }
            }
        }
    }
    let hero_page = s.hero_page().filter(|_| s.play.is_none() && s.open.is_empty() && s.personal_collection.is_none()
        && !s.show_sign_in && !s.welcome_shown() && s.search_closed());
    if hero_page.is_none() { s.hero_visible = [false; 3]; }
    // The free titles' has no waves behind it.
    let discovery = hero_page.is_some_and(|i| i != FREE_HERO);
    // 0.25 s, not 0.1: the TV tick is 100 ms and a Fire TV frame can take ~0.33 s, so a
    // 0.1 clamp would run the waves at a third of their intended speed there. Elsewhere
    // this only matters after a hitch, where catching up is the honest behaviour anyway.
    let dt = (now - s.waves_last).clamp(0.0, 0.25);
    let waves_mode = s.waves_mode();
    // The waves are behind Discovery alone, on every device.
    let waves_page = if ui::tv_layout() {
        s.open.is_empty() && s.personal_collection.is_none() && s.search_closed() && s.dest.home_index().is_some()
    } else { ui::page_waves(s) };
    let waves_on_screen = waves_page && s.waves_visible && s.play.is_none() && !s.scanning_qr
        && !s.show_sign_in && !s.welcome_shown() && s.handle.is_minimized() != Some(true);
    // Becoming visible (first mount, returning to Discovery, unminimizing) arms a full
    // window, so the first view is not short-changed by a startup slower than it.
    // While continuously visible the window is only re-armed by `stir` (which arms a
    // shorter one on TV — see there). On TV this arm is flap-guarded: on long shelves
    // `waves_visible` can toggle as the section scrolls in and out, and the unguarded
    // re-arm kept Movies repainting at ~3 fps forever with no input at all. TV arms
    // here only when the window has expired and the last such arm is over 30 s old;
    // otherwise becoming visible does not extend the window (route/input stirs in
    // `select`/`back` and the poll focus-change stir above still arm it).
    // Off never arms: the window and its flap guard stay untouched (no wake follows from
    // them either way — `moving`/tint below are already gated on the mode).
    if waves_mode != "off" && waves_on_screen && !s.waves_was_on_screen {
        let tv = ui::tv_layout();
        if !tv || (s.waves_until <= now && now - s.waves_visible_armed_at > 30.0) {
            s.waves_until = now + if tv { 4.0 } else { 8.0 };
            s.waves_visible_armed_at = now;
        }
    }
    s.waves_was_on_screen = waves_on_screen;
    // They keep moving for as long as they show, as Compose's do, but on a TV: scrolling doesn't `stir`, so a window ran
    // out in the middle of one and left them frozen.
    let moving = waves_mode == "live" && waves_on_screen && !s.prefs.reduce_motion && (!ui::tv_layout() || s.clock < s.waves_until);
    // TV/arm32 take the CPU-tile path (see `ui::waves_pixels_path`): poll advances
    // `waves_time` only when it actually regenerates the tile (below), at the capped
    // 200 ms cadence, and `clock` there means the same capped tile animation (the
    // shader clock it names never runs). The shader path advances the Live as before.
    let pixels_path = ui::waves_pixels_path();
    let clock_pixels = pixels_path && waves_mode == "clock" && waves_on_screen && !s.prefs.reduce_motion && s.clock < s.waves_until;
    // On TV, hold the waves still while artwork is in flight: those frames are already
    // saturated with uploads, and a shader-only redraw on top of each one is what made
    // navigation feel a third of a second behind. The tick below still runs, so the
    // waves resume by themselves once loading settles.
    // The shader's waves step 30 times a second however often poll runs (Compose's rate), so they never ask for more
    // frames than that. They share `waves_pixels_at` with the tile: a device draws only one of the two.
    if moving && !pixels_path && !(ui::tv_layout() && s.images.any_pending()) && now - s.waves_pixels_at >= 0.03 {
        let step = (now - s.waves_pixels_at).clamp(0.0, 0.25);
        s.waves_time.set(s.waves_time.get() + step as f32);
        s.waves_pixels_at = now;
    }
    s.waves_last = now;
    let mut tint_moving = false;
    if waves_mode != "off" && waves_on_screen {
        if let Some(art) = changed_copy(s.art.as_deref(), s.current_art(), |u| {
            #[cfg(test)]
            crate::copy_watch::bump_art();
            u.to_owned()
        }) {
            s.art = art.clone();
            if let Some(url) = art { s.tint(url); } else { s.ink_target = ink_tones([0.16, 0.17, 0.18]); }
        }
        // TV snaps the tint in one frame: the exponential chase otherwise wakes poll
        // independently of `waves_until` for ~9 s after every art/target change.
        let blend = if s.prefs.reduce_motion || ui::tv_layout() { 1.0 } else { 1.0 - (-dt as f32 * 0.55).exp() };
        for (ink, target) in s.inks.iter().zip(s.ink_target) {
            let current = ink.get();
            if current != target {
                let unsettled = (0..3).any(|i| (target[i] - current[i]).abs() > 0.002);
                ink.set(if unsettled { std::array::from_fn(|i| current[i] + (target[i] - current[i]) * blend) } else { target });
                tint_moving |= unsettled;
            }
        }
    }
    // TV/arm32 CPU tile: regenerate at most every 200 ms while moving (and not while TV
    // artwork is pending, mirroring the hold above), once when the tint changes, and once
    // for the first frame. `Pixels::set` wakes only windows showing the tile and uploads
    // the dirty frame — no view rebuild, no shader pipeline. Off never reaches here.
    if pixels_path && waves_mode != "off" {
        let ink_now = [s.inks[0].get(), s.inks[1].get(), s.inks[2].get(), s.inks[3].get()];
        let ink_changed = ink_now != s.waves_pixels_ink;
        let due = (moving || clock_pixels) && now - s.waves_pixels_at >= 0.2 && !(ui::tv_layout() && s.images.any_pending());
        // Showable now, or not yet generated while Discovery is up: the first tile must
        // exist before the first paint that can show it, since `waves_visible` is only
        // set by that paint and nothing wakes poll for a first TV frame.
        let showable = waves_on_screen || (!s.waves_pixels_ready && discovery);
        if showable && (!s.waves_pixels_ready || ink_changed || due) {
            // Live and clock tiles both animate by the same capped phase step: the
            // shader path's per-poll advance above is gated off for this path, so the
            // phase must move here or every regenerated tile would be identical.
            if due {
                let step = (now - s.waves_pixels_at).clamp(0.0, 0.25);
                s.waves_time.set(s.waves_time.get() + step as f32);
            }
            s.waves_pixels.set(WAVES_TILE_W, WAVES_TILE_H, waves_tile_bytes(&ink_now, s.waves_time.get()));
            s.waves_pixels_at = now;
            s.waves_pixels_ink = ink_now;
            s.waves_pixels_ready = true;
        }
    }
    // While any download is running or queued anywhere — not just on the Library page or in an
    // open Sources sheet — refresh /api/downloads about once a second, so the sidebar indicator, an
    // open popover and a copy finishing (its row flips to Downloaded without a reopen) all follow.
    // The speed bars are sampled in load_downloads, on the refresh itself. Failed or done copies
    // alone keep no wake: nothing is coming that a fetch would change.
    let sources_open = s.open.last().is_some_and(|o| o.sources.is_some()) || s.player_sources;
    let saving_active = s.sources.as_ref().is_some_and(|(_, l)| l.saving.iter().any(|x| x.state == "queued" || x.state == "running"));
    let downloads_active = s.downloads.iter().any(|d| d.state == "running" || d.state == "queued");
    if sources_open && now - s.sources_at > 1.0 {
        if let Some((path, _)) = s.sources.clone() {
            if saving_active || downloads_active { s.fetch_sources(&path, false); }
        }
    }
    if sources_open && saving_active { tx.wake_after(std::time::Duration::from_secs(1)); }
    s.follow_downloads(now, s.downloads_open || sources_open || s.show_sources_open, tx);
    changed |= s.poll_recordings(now, tx);
    if let Some((jcode, _, deadline)) = s.join_showing.clone() {
        if now > deadline {
            s.join_showing = None;
            s.approve_pending = None;
            s.account_note = Some(crate::t!("That code ran out. Show a new one.").into());
            changed = true;
        } else if now - s.join_poll_at >= 3.0 {
            s.join_poll_at = now;
            let body = serde_json::json!({ "code": jcode }).to_string();
            net::post_then(&s.handle, "/account/invite-info", body, move |s, r, _| {
                if let Ok(v) = r {
                    if s.approve_pending.is_none() {
                        if let (Some(pair), Some(dev)) = (v["code"].as_str(), v["device"].as_object()) {
                            let name = dev["name"].as_str().unwrap_or(crate::t!("a device")).to_string();
                            let fp = dev["fingerprint"].as_str().unwrap_or("").to_string();
                            s.approve_pending = Some((pair.to_string(), name, fp));
                        }
                    }
                }
            });
            tx.wake_after(std::time::Duration::from_secs(3));
        }
    }
    #[cfg(target_os = "android")]
    if s.scanning_qr {
        // A decoded code is consumed first, before any camera (re)open logic: a
        // decode can land just as the camera/worker exits, and reopening the
        // camera first would race (and lose) that result.
        if let Some(text) = rune::android::take_decoded() {
            s.scanning_qr = false;
            rune::android::close_camera();
            s.qr_preview = None;
            s.route_qr_text(text);
            changed = true;
        } else if !rune::android::cam_open() {
            if crate::android::has_camera_permission() {
                if s.qr_camera_since <= 0.0 { s.qr_camera_since = now; }
                if now - s.qr_camera_since > 10.0 {
                    s.stop_qr_scan();
                    s.qr_note(crate::t!("The camera couldn’t start. Type the code instead.").into());
                    changed = true;
                } else if s.qr_camera_try <= 0.0 || now - s.qr_camera_try >= 2.0 {
                    s.qr_camera_try = now;
                    rune::android::open_camera();
                }
            } else if qr_permission_timed_out(now - s.qr_started_at) {
                // The permission dialog may still be open and undecided, so this
                // grace is far longer than the old 3 s abort (which raced the
                // dialog); Cancel/Escape still stop the scan at any point.
                s.stop_qr_scan();
                s.qr_note(crate::t!("Camera permission denied — allow Camera in Android Settings, or type the TV's code instead.").into());
                changed = true;
            }
        } else if let Some((rw, rh, rgba, ver)) = rune::android::latest_preview() {
            if ver != s.qr_preview_ver {
                s.qr_preview_ver = ver;
                s.qr_preview = Some(rune::image::Pixels::from_rgba(rw, rh, (*rgba).clone()));
                changed = true;
            }
        }
        if s.scanning_qr && now - s.qr_started_at > QR_SCAN_TIMEOUT_SECS {
            s.stop_qr_scan();
            s.qr_note(crate::t!("QR scan timed out — try again.").into());
            changed = true;
        }
        if s.scanning_qr {
            tx.wake_after(std::time::Duration::from_millis(120));
        }
    }
    changed |= poll_search(s, now, tx);
    changed |= ui::shortcuts::poll(s, now, tx);
    changed |= rooms::poll(s, now, tx);
    // A page whose request failed (core still reading the playlists, say) said "Loading…" for good.
    if let Some(at) = s.page_retry {
        if now >= at {
            s.page_retry = None;
            match s.open.last().map(|o| (o.card.clone(), o.page.as_ref().is_none_or(|p| !p.coming.is_empty()), o.person.as_ref().map(|(id, page)| (*id, page.is_none())))) {
                Some((_, _, Some((id, true)))) => s.load_person(id),
                Some((card, true, None)) => { let _ = s.title(card); }
                _ => {}
            }
        } else {
            tx.wake_after(std::time::Duration::from_secs_f64(at - now));
        }
    }
    // Rotate only while the discovery hero is on screen. Browsing shelves keeps its palette stable.
    let visible_hero = hero_page.filter(|&i| s.hero_visible[i]);
    if let Some(i) = visible_hero.filter(|_| now - s.hero_at >= HERO_INTERVAL) {
        s.hero_at = now;
        // Awake for this anyway.
        if i == FREE_HERO && now >= s.free_now_due { s.load_free_now(); }
        let n = s.hero_home(i).map_or(0, |h| h.featured.len());
        if n > 1 { s.hero[i] = (s.hero[i] + 1) % n; changed = true; tx.animated(); }
    }
    #[cfg(engine)]
    if s.mv_can_settle() { s.settle_multiview(tx); }
    #[cfg(engine)]
    let mut mv = s.multiview.is_some();
    #[cfg(not(engine))]
    let mv = false;
    #[cfg(not(engine))]
    let _ = &mv;
    if !mv && s.play.as_ref().is_some_and(|p| p.fallback_requested) {
        if let Some(p) = &mut s.play { p.fallback_requested = false; }
        s.start_fallback();
    }
    #[cfg(engine)]
    if mv && s.poll_multiview(now, tx) { changed = true; }
    #[cfg(engine)]
    if s.mv_can_settle() { s.settle_multiview(tx); }
    #[cfg(engine)]
    if mv && s.multiview.is_none() { mv = false; }
    if !mv {
        s.poll_in_use(now);
        changed |= s.poll_waiting(now);
    }
    s.keep_awake(now, tx);
    if let Some(t) = &s.taken {
        if s.play.is_some() || (t.mine && now >= t.since + in_use::TAKEN_FOR) { s.taken = None; } else if t.mine { tx.wake_after(std::time::Duration::from_secs(1)); }
    }
    s.poll_watching();
    if let Some(p) = s.play.as_mut().filter(|p| p.note.as_ref().is_some_and(|n| now >= n.1)) { p.note = None; changed = true; }
    // A live stream that won't play: the next one there is of it, while there is. One the provider is only too busy for
    // keeps its turn, unless the playlist's stream has been free all the while.
    let given_up = |p: &Play| p.gave_up() || p.waits.as_ref().is_some_and(|w| w.only_this(now));
    if !mv && s.play.as_ref().is_some_and(|p| p.is_live() && !p.opened && p.in_use.holder.is_none() && given_up(p)) && s.next_copy(tx) { return true; }
    // Play pressed in the error state, or a busy-provider error whose retry time came: reopen at the checkpoint.
    if s.play.as_ref().is_some_and(|p| p.retry_requested || (p.retry_at > 0.0 && now >= p.retry_at)) {
        let mut asked = false;
        if let Some(p) = &mut s.play { asked = std::mem::take(&mut p.retry_requested); p.retry_at = 0.0; }
        if asked && !mv { s.play_again(); } else { s.retry_playback(); }
        tx.wake_after(std::time::Duration::from_millis(250));
        return true;
    }
    #[cfg(engine)]
    let others = s.live.more_to_try();
    if s.play.is_some() { ui::downloads::watch_away(s); }
    s.ensure_slow_sources(now);
    #[cfg(engine)]
    let mut opened_now = false;
    #[cfg(not(engine))]
    let opened_now = false;
    if let Some(p) = &mut s.play {
        let previous = p.checkpoint;
        update_checkpoint(p);
        let playing = p.playing();
        let paused = p.was_playing && !playing;
        let resumed = !p.was_playing && playing;
        p.was_playing = playing;
        // Resume (by any path: button, media key, space) unpins TV-hidden/pinned controls
        // and re-arms the 3s auto-hide, so a pin from before the pause cannot stick forever.
        if resumed && !p.panels_open() {
            p.controls_pinned = false;
            p.tv_controls_hidden = false;
            p.shown_until = now + 3.0;
        }
        if paused || (p.checkpoint - previous).abs() > 3.0 || now - p.saved_at > 5.0 {
            p.saved_at = now;
            save_position(&s.handle, p, paused);
        }
        let state = p.player.as_ref().map(|pl| pl.state());
        #[cfg(engine)]
        poll_tap(p);
        // Playback just ended: upload any partial tap segments now (autoplay-off otherwise strands
        // them until the player is left; autoplay flushes via next()).
        #[cfg(engine)]
        if p.video.as_ref().is_some_and(|v| v.ended()) { flush_tap(p); }
        // Ranges core detected from prints other plays sent (this episode's neighbours included):
        // ask while playing so a later episode knows its intro before it starts.
        if !p.is_live() && !p.is_past() && now - p.skips_checked_at >= 30.0 && (p.item.intro.is_none() || p.item.credits.is_none() || p.intro_provisional || p.credits_provisional || p.intro_ref.is_empty() || p.credits_ref.is_empty()) {
            p.skips_checked_at = now;
            let asked = p.item.media_key.clone();
            let path = skips_path(&asked, s.prefs.introdb);
            net::get(&s.handle, &path, move |s: &mut State, r: Result<serde_json::Value, String>, _| {
                if let Ok(v) = r {
                    if let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == asked) {
                        let range = |o: &serde_json::Value| -> Option<[f64; 2]> {
                            let a = o.as_array()?;
                            Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])
                        };
                        if p.item.intro.is_none() || p.intro_provisional {
                            p.item.intro = range(&v["intro"]);
                            p.intro_provisional = v["introProvisional"] == true;
                        }
                        if p.item.credits.is_none() || p.credits_provisional {
                            let credits = range(&v["credits"]);
                            if let Some(r) = credits {
                                eprintln!("jasktv: credits {}:{:02}–{}:{:02} for {}", (r[0] / 60.0) as u32, (r[0] % 60.0) as u32, (r[1] / 60.0) as u32, (r[1] % 60.0) as u32, p.item.media_key);
                            }
                            p.item.credits = credits;
                            p.credits_provisional = v["creditsProvisional"] == true;
                        }
                        let u32s = |o: &serde_json::Value| -> Vec<u32> {
                            o.as_array().map(|a| a.iter().filter_map(|n| n.as_u64().and_then(|u| u32::try_from(u).ok())).collect()).unwrap_or_default()
                        };
                        if p.intro_ref.is_empty() { p.intro_ref = std::sync::Arc::<[u32]>::from(u32s(&v["introPrints"])); }
                        if p.credits_ref.is_empty() { p.credits_ref = std::sync::Arc::<[u32]>::from(u32s(&v["creditsPrints"])); }
                    }
                }
            });
        }
        #[cfg(engine)]
        if let Some(v) = &p.video {
            if p.is_live() {
                p.duration = 0.0;
                let t = v.time();
                // It caught up with what there is: live is that much later from here on.
                let dry = v.stalled() && v.held().is_none_or(|(_, to)| t > to - 5.0);
                if v.playing() { p.has_played = true; }
                p.stuck_at = if p.opened && v.stalled() { p.stuck_at.or(Some(now)) } else { None };
                if !p.opened { p.lead = f64::NEG_INFINITY; } else if dry { p.lead = t - now; } else if v.playing() { p.lead = p.lead.max(t - now); }
            }
            // Drawn again then, even with the controls hidden: the ring and the black behind it have to go.
            if !p.opened && has_opened(v.loading(), v.failed().is_some()) {
                if v.failed().is_none() { eprintln!("jasktv: first picture {} ms after Play ({})", net::wall_ms() - p.pressed, p.item.media_key.split('|').next().unwrap_or("")); }
                p.opened = true;
                opened_now = true;
                changed = true;
            }
            // Source attempts are preserved until this source is actually playing — a
            // first picture on a backend that then fails must not forget what was tried.
            if p.opened && v.playing() && p.error.is_none() { p.tried_sources.clear(); }
            let (intro, credits) = v.skips();
            if intro.is_some() && (p.item.intro.is_none() || p.intro_provisional) { p.item.intro = intro; p.intro_provisional = false; }
            if credits.is_some() && (p.item.credits.is_none() || p.credits_provisional) {
                if let Some(r) = credits { eprintln!("jasktv: credits {}:{:02}–{}:{:02} for {}", (r[0] / 60.0) as u32, (r[0] % 60.0) as u32, (r[1] / 60.0) as u32, (r[1] % 60.0) as u32, p.item.media_key); }
                p.item.credits = credits;
                p.credits_provisional = false;
            }
            if p.pause_after_recovery && !v.loading() {
                v.set_playing(false);
                p.pause_after_recovery = false;
            }
            // The provider's stand-in for a channel with nothing on it: the next copy, as after one that never opened.
            // Or one that is only black, or core's word that there's nothing on it (404), which it gives only when no other
            // device is in the way.
            let nothing = if mv || !p.is_live() || p.error.is_some() { "" }
                else if let Some(found) = v.failed().filter(|_| !p.opened).and_then(|why| core_found(&why)) { found }
                else if v.loading() { "" } else if stand_in_clip(v.duration()) { "clip" } else if v.black() { "black" } else { "" };
            if !nothing.is_empty() {
                eprintln!("jasktv: nothing on this live stream: {nothing}, {:.0} s long", v.duration());
                p.error = Some(if nothing == "black" { crate::t!("This stream is only a black picture. Try another one.").into() } else { crate::t!("Nothing is on this stream right now. Try another one.").into() });
                p.nothing = nothing;
                // It had a picture's record already if it was black for longer than that takes. A 404 is kept as one that wouldn't open.
                p.stream_noted = false;
                p.opened = false;
                flush_tap(p);
                reset_tap(p);
                p.video = None;
                tx.wake_after(std::time::Duration::from_millis(16));
                return true;
            }
            // Refused because another device has the stream? The answer to that says so in a moment.
            if !p.opened && p.asking() && v.failed().is_some() { tx.wake_after(std::time::Duration::from_millis(50)); return changed; }
            // An add-on's film has more copies than this one. A drop in the middle of one is a dropped connection first.
            if !mv && p.from_addon() {
                let (clip, failed, slow) = (!v.loading() && stand_in_clip(v.duration()), v.failed().is_some(), v.open_timed_out());
                let done = (!p.opened && p.recovery_tries == 0) || p.recovery_tries >= 2 || v.engine_unsupported();
                let why = if clip { "clip" } else if !done { "" } else if failed && v.engine_unsupported() { "unsupported" } else if failed { "failed" } else if slow { "slow" } else { "" };
                if !why.is_empty() {
                    eprintln!("jasktv: this copy won't play: {why}");
                    s.another_copy(why);
                    tx.wake_after(std::time::Duration::from_millis(16));
                    return true;
                }
                if p.opened && !v.loading() && p.error.is_none() {
                    let key = p.item.media_key.clone();
                    if !p.copy_asked {
                        p.copy_asked = true;
                        net::get(&s.handle, &format!("/api/addons/opened?k={}", enc(&key)), move |s: &mut State, r: Result<OpenedCopy, String>, tx| {
                            let until = s.clock + 7.0;
                            let (Some(p), Ok(o)) = (s.play.as_mut().filter(|p| p.item.media_key == key && p.copy_asked), r) else { return };
                            p.copy = o.copy;
                            p.note = o.note.map(|n| (n, until));
                            tx.wake_after(std::time::Duration::from_millis(7100));
                        });
                    } else if !p.copy_played && v.playing() && p.checkpoint - p.offset > 60.0 {
                        (p.copy_played, p.copy_tries) = (true, 0);
                        net::post("/api/addons/played", serde_json::json!({ "k": key }).to_string());
                    }
                }
            }
            let why = v.failed().or_else(|| (v.open_timed_out() && now - p.refused_at > 20.0).then(|| "5XX: open timed out".to_string()));
            // Open, with a picture even, and still nothing plays: another one, or this one anew when it did before.
            let stuck = p.stuck_at.is_some_and(|at| now - at > if p.has_played { STUCK } else { NEVER_BEGAN });
            let why = why.or_else(|| stuck.then(|| if p.has_played { STOPPED_COMING } else { NEVER_PLAYED }.to_string()));
            // With seconds of it loaded, waiting for more isn't why.
            if stuck { p.unplayable |= !p.has_played && v.held().is_some_and(|(_, to)| to - v.time() >= 3.0); (p.opened, p.stuck_at) = (p.has_played, None); p.has_played = false; }
            if !mv && why.as_deref().is_some_and(|why| p.in_use.refused(why)) { p.opened = false; tx.wake_after(std::time::Duration::from_millis(16)); return true; }
            if let Some(why) = why {
                if mv {
                    if p.error.is_none() {
                        p.error = Some(cannot_play(&why));
                        changed = true;
                    }
                    tx.wake_after(std::time::Duration::from_millis(250));
                } else {
                let at = p.checkpoint;
                // Standing still isn’t paused: it plays again once it is back.
                let was_playing = v.playing() || stuck;
                let was_opened = p.opened;
                // ExoPlayer cannot play this stream at all (unsupported container/manifest/
                // decoder class): retrying cannot fix it, so fail the item directly through Exo.
                if v.engine_unsupported() {
                    report_fault(format!("the player can't play this ({})", plain_why(&why)));
                    p.unplayable = true;
                    p.error = Some(cannot_play(&why));
                    if p.is_live() { p.opened = false; }
                    p.offset = p.checkpoint;
                    flush_tap(p);
                    reset_tap(p);
                    p.video = None;
                    save_position(&s.handle, p, true);
                    tx.wake_after(std::time::Duration::from_millis(250));
                    return true;
                }
                let live = p.is_live();
                let most = if live && !others { 4 } else { 2 };
                if (was_opened || p.recovery_tries > 0) && p.recovery_tries < most {
                    let at = if live { 0.0 } else { at };
                    p.recovery_tries += 1;
                    p.recovered_at = now;
                    save_position(&s.handle, p, false);
                    p.offset = at;
                    p.opened = false;
                    p.pause_after_recovery |= !was_playing;
                    flush_tap(p);
                    reset_tap(p);
                    // Asked for as the first time: another device may have taken the stream, and is not cut off.
                    s.mv_play_lane = 0;
                    p.video = Some(backend::open(play_play_address(p), at, s.waker.clone(), s.prefs.clone(), std::time::Duration::from_secs(p.recovery_tries.into())));
                    p.apply_volume();
                    s.prime_subtitles();
                    tx.wake_after(std::time::Duration::from_millis(250));
                    return true;
                }
                // The provider busy (5xx: another stream holds its connection, or the last one hasn't closed yet):
                // direct play again shortly, for up to about 20 s, rather than the server's stream.
                // A timed-out open is a stalled provider connection, not a full one: retry it
                // briefly, then let the fallback below switch source instead of spinning for minutes.
                let busy_limit = if timed_out(&why) { 5 } else { 10 };
                // A live stream that has sent nothing in all that time has others to go to.
                let busy = too_busy(&why) && !(live && others && timed_out(&why));
                if busy && p.busy_tries < busy_limit {
                    p.busy_tries += 1;
                    eprintln!("jasktv: the provider is busy ({why}); trying again ({})", p.busy_tries);
                    let at = if p.is_live() { 0.0 } else { p.checkpoint };
                    let url = play_play_address(p);
                    flush_tap(p);
                    reset_tap(p);
                    // 2 s apart, about 20 s in all: providers can take that long to let go of a closed stream.
                    s.mv_play_lane = 0;
                    p.video = Some(backend::open(url, at, s.waker.clone(), s.prefs.clone(), std::time::Duration::from_secs(2)));
                    p.apply_volume();
                    s.prime_subtitles();
                    tx.wake_after(std::time::Duration::from_millis(250));
                    return true;
                }
                // FFmpeg plays anything a converted stream could, and the provider's limits are the same either
                // way: say what went wrong instead of switching paths.
                report_fault(format!("couldn't play this ({})", plain_why(&why)));
                p.error = Some(if busy { crate::t!("The provider is busy: another stream is using your connection. Retrying automatically…").to_owned() }
                    else { cannot_play(&why) });
                // Busy is transient (the other stream ends, or core's idle work aborts): keep trying
                // for as long as the player stays open, and as often: a channel is let go of after about a minute, and starts
                // as soon as it is. One that only says nothing is asked less.
                if busy { p.retry_at = now + if timed_out(&why) { 10.0 } else { 2.0 }; if p.item.tmdb.is_some() { p.fallback_requested = true; } }
                // It may have played before: it's as good as never opened now, and the next one is tried. Remembered
                // against it only when it is the stream's own doing.
                if live { p.opened = false; p.stream_noted |= !its_own_doing(&why); }
                p.offset = p.checkpoint;
                flush_tap(p);
                reset_tap(p);
                p.video = None;
                save_position(&s.handle, p, true);
                tx.wake_after(std::time::Duration::from_millis(250));
                return true;
                }
            }
            // It has played well since: a drop later in a long film is a first one again.
            if p.recovery_tries > 0 && v.playing() && !v.loading() && now - p.recovered_at > 60.0 { p.recovery_tries = 0; }
            // With autoplay off a film stays at its end, once.
            if v.ended() && (p.is_live() || s.prefs.autoplay || v.playing()) {
                if mv {
                    if p.error.is_none() { p.error = Some(crate::t!("This stream ended.").into()); changed = true; }
                    tx.wake_after(std::time::Duration::from_millis(250));
                } else {
                // Many providers close a channel's connection now and then. Only one that stays closed has ended.
                if p.is_live() && p.recovery_tries < 4 {
                    p.recovery_tries += 1;
                    p.recovered_at = now;
                    p.opened = false;
                    flush_tap(p);
                    reset_tap(p);
                    s.mv_play_lane = 0;
                    p.video = Some(backend::open(play_play_address(p), 0.0, s.waker.clone(), s.prefs.clone(), std::time::Duration::from_secs(p.recovery_tries.into())));
                    p.apply_volume();
                    s.prime_subtitles();
                } else if p.is_live() {
                    p.error = Some(BROADCAST_ENDED.into());
                    (p.opened, p.stream_noted) = (false, true);
                    p.video = None;
                } else if p.is_past() && s.live.return_to.is_some() { s.back_to_live(); } else if s.prefs.autoplay { s.next(tx); } else { v.set_playing(false); }
                tx.wake_after(std::time::Duration::from_millis(250));
                return true;
                }
            }
        }
        if matches!(state, Some(rune::PlayerState::Playing | rune::PlayerState::Ready)) {
            p.opened = true;
            p.previous = None;
            if matches!(state, Some(rune::PlayerState::Playing)) { p.tried_sources.clear(); }
        }
        if matches!(state, Some(rune::PlayerState::Failed(_))) && p.error.is_none() {
            p.previous = None;
            p.error = Some(crate::t!("This didn't play.").into());
        }
        {
            let lines = s.dl.away.lock().unwrap_or_else(|e| e.into_inner());
            if slow_line_check(p, s.sources.as_ref(), lines.as_slice()) { changed = true; }
        }
        let ended = matches!(state, Some(rune::PlayerState::Ended)) || (p.duration > 0.0 && p.time() >= p.duration - 0.5 && !p.playing() && p.player.is_some());
        if ended {
            if !cfg!(engine) || s.prefs.autoplay { s.next(tx); }
            else if let Some(pl) = &p.player { pl.pause(); }
        }
        // While it opens, the spinner turns smoothly; otherwise four checks a second are enough.
        let opening = s.play.as_ref().is_some_and(|p| p.loading() || p.stalled() || p.waits.is_some());
        // Exo overlay with the controls hidden and no panel open (the test the redraw
        // suppression below applies): nothing in the Rune layer changes between checks except
        // the skip pill, the end of the stream, the 5 s checkpoint saves and the 1 s stats
        // sampler, so poll at 1 Hz instead of 4 Hz while it plays hidden — unless a skip or
        // end boundary is within 2 s, where the 250 ms cadence lands the pill (and the next
        // episode on autoplay) as before. Read fresh off `s.play`: the `ended` path above may
        // just have replaced it via `next`.
        #[cfg(engine)]
        let quiet_overlay = !opening && s.play.as_ref().is_some_and(|p| {
            p.error.is_none() && p.playing() && !p.was_shown && !p.panels_open()
                && p.video.as_ref().is_some_and(|v| v.overlay()) && {
                    let t = p.time();
                    !(p.item.intro.is_some_and(|r| (t - r[0]).abs() < 2.0 || (t - (r[1] - 1.0)).abs() < 2.0)
                        || p.item.credits.is_some_and(|r| (t - r[0]).abs() < 2.0 || (t - r[1]).abs() < 2.0)
                        || (p.duration > 0.0 && p.duration - t < 2.0 && t < p.duration))
                }
        });
        #[cfg(not(engine))]
        let quiet_overlay = false;
        tx.wake_after(std::time::Duration::from_millis(if opening { 16 } else if quiet_overlay { 1000 } else { 250 }));
        // A backend that has just opened with a track (or is about to pick one, as Exo does) must have
        // the look and timing before this tick reads which line is up.
        if opened_now { s.prime_subtitles(); }
        if opened_now && s.player_sources && s.play.as_mut().is_some_and(|p| std::mem::take(&mut p.offered)) { s.dismiss_sources(); }
        // A line comes and goes when it is to, not at the next of those.
        let later = s.play.as_ref().filter(|p| s.subtitles_on(p)).map_or(0, |p| s.subtitle_timing(p));
        #[cfg(not(engine))]
        let _ = later;
        #[cfg(engine)]
        if let Some(p) = s.play.as_ref().filter(|p| !opening && p.playing()) {
            if let Some(v) = &p.video {
                // Of those from outside no engine says when, and with the controls hidden a poll may be a second away.
                if let Some(due) = p.found.change(p.time(), later).map(|d| d / v.speed().max(0.1)).filter(|d| *d < 1.0) { tx.wake_after(std::time::Duration::from_secs_f64(due + 0.004)); }
                if let Some(due) = v.subtitles_change(p.time()).map(|d| d / v.speed().max(0.1)).filter(|d| *d < 0.25) { tx.wake_after(std::time::Duration::from_secs_f64(due + 0.004)); }
            }
        }
        s.tend_found_subtitles();
        if !opened_now { s.tell_subtitles(); }
        // The native surface presents each picture independently. While controls are hidden,
        // UI updates need only follow subtitle changes and the coarse skip-button clock.
        if let Some(p) = &mut s.play {
            let playing = p.playing();
            #[cfg(engine)]
            let hidden_native = playing && !p.was_shown && p.video.is_some() && !p.panels_open();
            #[cfg(not(engine))]
            let hidden_native = false;
            #[cfg(engine)]
            let read_to = if !playing { p.video.as_ref().and_then(|v| v.reading()).map_or(0, |r| r.read_to as i64) } else { 0 };
            #[cfg(not(engine))]
            let read_to = 0;
            #[cfg(engine)]
            let overlay_hidden = hidden_native && p.video.as_ref().is_some_and(|v| v.overlay());
            #[cfg(not(engine))]
            let overlay_hidden = false;
            // A live stream's controls and lists have no running clock: what they show changes by the minute, or with an
            // answer or a press, which draw them themselves.
            #[cfg(engine)]
            let (badge, words) = p.video.as_ref().map_or((false, false), |v| (v.badge().is_some(), v.subtitle_track() >= 0 || p.found.on.is_some()));
            #[cfg(not(engine))]
            let (badge, words) = (false, false);
            let still = p.is_live() && playing && !words && !p.stats_open_active() && p.in_use.holder.is_none();
            let now_drawn = if opening || p.error.is_some() { None } else if still { Some((ui::live::minute(), badge as i64)) }
                else { (!playing || hidden_native).then(|| ((p.time() * 4.0) as i64, read_to)) };
            // With the controls hidden, a line that comes or goes is what there is to draw: once each, on Android too,
            // whose player wakes this when one does.
            #[cfg(engine)]
            {
                let subtitles = p.video.as_ref().filter(|_| words).map(|v| p.found.up(p.time(), later).unwrap_or_else(|| v.subtitles(p.time()))).unwrap_or_default();
                if subtitles != p.drawn_subtitle { changed = true; }
                p.drawn_subtitle = subtitles;
            }
            // Exo overlay video presents on its own hardware plane; while controls are hidden
            // there is nothing in the Rune layer to redraw — except the skip pill appearing or
            // leaving, which the quarter-second clock in the else branch would otherwise catch
            // (the pill mounts even with controls hidden, see ui.rs player()).
            let t = p.time();
            let skip_now = p.item.intro.is_some_and(|r| t >= r[0] && t < r[1] - 1.0)
                || (p.in_credits(t) && (p.item.credits.is_some() || !p.queue.is_empty() || p.item.subtitle.is_some()));
            if overlay_hidden {
                p.drawn = None;
                if skip_now != p.skip_shown { changed = true; }
            } else {
                if now_drawn.is_none() || now_drawn != p.drawn { changed = true; }
                p.drawn = now_drawn;
            }
            p.skip_shown = skip_now;
        } else { changed = true; }
    } else if moving || tint_moving || clock_pixels {
        // TV ticks at 5 Hz, not 30: the waves are a slow gradient drift, and at 1080p on
        // a Fire TV each tick is a full-screen redraw competing with the keyframe the
        // user is actually waiting for. Desktop/phone keep the smooth 33 ms cadence.
        tx.wake_after(std::time::Duration::from_millis(if ui::tv_layout() { 200 } else { 33 }));
    } else if waves_mode == "live" && !waves_on_screen && !ui::tv_layout() && s.waves_visible && ui::page_waves(s) {
        // The page has them in view but nothing can be seen (minimized, or something is over the page): look again in a
        // second. Scrolling them into view wakes poll itself.
        tx.wake_after(std::time::Duration::from_secs(1));
    } else if visible_hero.is_some() {
        // Asleep until the visible hero's next turn.
        tx.wake_after(std::time::Duration::from_secs_f64((s.hero_at + HERO_INTERVAL + 0.05 - now).max(0.05)));
    }
    changed || changed_stats
}

/// "S{s} E{n} · {name}" / "S{s} E{n}" (core's continuation titles and episode labels) → (s, e).
fn parse_episode_label(title: &str) -> Option<(i64, i64)> {
    let t = title.trim_start();
    fn num(s: &str) -> Option<(i64, &str)> {
        let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        if end == 0 { return None; }
        Some((s[..end].parse().ok()?, &s[end..]))
    }
    let (season, rest) = num(t.strip_prefix('S')?)?;
    let (episode, rest) = num(rest.trim_start().strip_prefix('E')?)?;
    if rest.is_empty() || rest.starts_with([' ', '·']) { Some((season, episode)) } else { None }
}

#[cfg(test)]
thread_local! { static KEY_ENCODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// How many times [`enc`] was called since the last call.
#[cfg(test)]
pub(crate) fn take_key_encodes() -> usize { KEY_ENCODES.with(|c| c.replace(0)) }

pub fn enc(s: &str) -> String {
    #[cfg(test)]
    KEY_ENCODES.with(|c| c.set(c.get() + 1));
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Whether `encoded` is `raw` as [`enc`] writes it, without making the copy a per-poll lookup would throw away.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn is_encoded(raw: &str, encoded: &str) -> bool {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let b = encoded.as_bytes();
    let mut i = 0;
    for &c in raw.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) {
            if b.get(i) != Some(&c) { return false; }
            i += 1;
        } else {
            if b.get(i) != Some(&b'%') || b.get(i + 1) != Some(&HEX[(c >> 4) as usize]) || b.get(i + 2) != Some(&HEX[(c & 15) as usize]) { return false; }
            i += 3;
        }
    }
    i == b.len()
}

/// A playing title's intro and credits request; IntroDB is asked only while this device's switch is on.
pub(crate) fn skips_path(key: &str, introdb: bool) -> String {
    let path = format!("/api/skips?k={}", enc(key));
    if introdb { path } else { format!("{path}&introdb=0") }
}

fn play_tv_sound(s: &State, kind: u8) { s.play_nav_sound(kind); }

/// Synthetic carriers for physical-remote Info/Guide keys. Rune's Android key table has no
/// Info/Guide key, so JaskActivity remaps those keycodes to plain F8/F9 (otherwise unused by
/// the app) before Rune sees them; a LAN remote sender can send the same `Function` keys via
/// `tx.send_key`. Channel Up/Down need no carrier: they ride PageUp/PageDown. A proper Rune
/// patch would map 165/166/167/172 natively and retire these.
const REMOTE_INFO_FUNCTION: u8 = 8;
const REMOTE_GUIDE_FUNCTION: u8 = 9;

fn media_key_action(s: &mut State, m: &rune::MediaKey, tx: &mut Tx) -> bool {
    use rune::MediaKey;
    let Some((playing, live, queued, t)) = s.play.as_ref().map(|p| (p.playing(), p.is_live(), !p.queue.is_empty(), p.time())) else { return false };
    match m {
        MediaKey::PlayPause => s.toggle_player(),
        MediaKey::Play => if !playing { s.toggle_player(); },
        MediaKey::Pause => if playing { s.toggle_player(); },
        MediaKey::FastForward => s.seek_to(t + 10.0),
        MediaKey::Rewind => s.seek_to(t - 10.0),
        MediaKey::Next => { if live { s.open_on_now("pause", tx); } else if queued { s.next(tx); } else { return false; } }
        MediaKey::Previous => { if live { s.open_on_now("pause", tx); } else if t > 15.0 { s.seek_to(0.0); } else { return false; } }
        MediaKey::Stop => s.stop(tx),
        _ => return false,
    }
    true
}

fn on_key_up(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    haptics::keyed();
    s.enter();
    // Astra P0 trace wrap (inert unless enabled): handler duration on guard drop.
    let _trace_guard = crate::trace::Guard::key(tx.input_time(), true);
    on_key_up_inner(s, ev, tx)
}

fn on_key_up_inner(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    use rune::Key;
    if s.tv_synthetic_enter && ev.key == Key::Enter {
        s.tv_synthetic_enter = false;
        return false;
    }
    if matches!(ev.key, Key::Left | Key::Right) { s.tv_seek_repeat = 0; }
    // Arrow release ends the repeat throttle (the player seek acceleration above is Left/Right only).
    if matches!(ev.key, Key::Up | Key::Down | Key::Left | Key::Right) {
        s.tv_repeat_at = None;
        s.tv_repeat_steps = 0;
        if ev.key == Key::Up {
            // Exactly one step per tap, decided atomically by the hold state: the
            // arming keydown already stepped (fresh Up bypasses the tap floor), so
            // any tracked/post-jump release is swallowed and synthesizes nothing.
            // Idle (no hold was armed — blocked route, player, modal) falls through.
            let (next, release) = up_hold_on_release(s.tv_up_hold);
            s.tv_up_hold = next;
            // Without this each release of Up built the whole page again.
            if release == UpHoldRelease::Swallow { tx.live_only(); return true; }
        } else {
            s.cancel_up_hold();
        }
    }
    if ev.key == Key::Enter {
        if s.tv_ok_down.is_none() && s.tv_long_fired && s.tv_context.is_none() {
            // A hold cancelled by an arrow/focus move latched `tv_long_fired`: swallow this
            // release (no synthetic press on the newly focused control) and unlatch.
            s.tv_long_fired = false;
            return true;
        }
        if let Some((started, _)) = s.tv_ok_down.take() {
            let fired = s.tv_long_fired;
            s.tv_long_fired = false;
            s.tv_hold_ring = None;
            if fired || s.clock - started >= 0.55 || s.tv_context.is_some() {
                // Long release: the press is consumed. Poll normally already opened the menu
                // and ticked; if this key-up beat it, open (and tick) here instead.
                if s.tv_context.is_none() && s.open_held(tx) { play_tv_sound(s, sound::NAV); }
                return true;
            }
            if s.tv_context.is_none() {
                play_tv_sound(s, sound::SELECT);
                s.tv_synthetic_enter = true;
                tx.send_key(KeyEvent { key: Key::Enter, mods: Default::default() });
            }
            return true;
        }
    }
    false
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    haptics::keyed();
    // The website's own presses are no one's to Rune, which would show where they lead at once (demo.rs, `scene_do`).
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    if matches!(ev.key, rune::Key::Up | rune::Key::Down | rune::Key::Left | rune::Key::Right) { tx.animated(); }
    s.enter();
    // Astra P0 trace wrap (inert unless enabled): handler duration + input stamp on guard drop.
    let _trace_guard = crate::trace::Guard::key(tx.input_time(), false);
    // Watch together's panel is modal on every layout: Back closes it first, and the keys go to its controls,
    // never to a shortcut or the player underneath it.
    if rooms::is_open(s) && !s.tv_typing() {
        if ev.key == rune::Key::Escape {
            if !tx.key_repeat() {
                let was_tv = ui::tv_layout();
                rooms::back(s, tx);
                if was_tv { play_tv_sound(s, sound::NAV); }
            }
            return true;
        }
        return false;
    }
    // What is written to the room is the room's, beside a film too: no letter of it is a shortcut, and Escape only leaves the box.
    if s.play.is_some() && tx.focused() == Some("room-chat-input") {
        if ev.key == rune::Key::Escape { tx.blur(); return true; }
        return false;
    }
    if ui::desktop_layout() { if let Some(done) = ui::shortcuts::press(s, ev, tx) { return done; } }
    on_key_inner(s, ev, tx)
}

fn on_key_inner(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    use rune::Key;
    if s.tv_synthetic_enter && ev.key == Key::Enter {
        s.tv_synthetic_enter = false;
        return false;
    }
    // Any real keydown after title/person entry counts as interaction: poll must
    // not later steal focus to the entry upgrade default.
    if s.title_entry_at.is_some() { s.title_entry_touched = true; }
    #[cfg(linked)]
    if s.devices.covers() { return false; }
    // Nothing chosen with the keyboard yet: the arrows move the row under the pointer.
    if matches!(ev.key, Key::Left | Key::Right) && ev.mods == rune::Mods::default() && s.play.is_none() && ui::desktop_layout() && tx.focused().is_none() {
        if let Some(row) = s.hover_row.clone() { components::slide_row(&row, if ev.key == Key::Left { -1.0 } else { 1.0 }, tx); return true; }
    }
    // TV does not stir on every raw key (repeats and edge no-ops armed ~8 s of 58 fps
    // waves after every press): there the stir happens in poll when the focused element
    // actually changes, plus the existing stirs in `select`/`back`/open routes.
    if s.play.is_none() && !ui::tv_layout() { s.stir(tx); }
    if ui::tv_layout() {
        // Set by the fresh-Up branch below when it arms the hold jump (and so this
        // keydown bypasses the tap floor further down — see `up_fresh_bypasses_gate`).
        let mut arm_up_jump = false;
        if ev.key != Key::Up && (!tx.key_repeat() || matches!(ev.key, Key::Down | Key::Left | Key::Right)) {
            s.cancel_up_hold();
        }
        if ev.key == Key::Up && up_hold_swallows(s.tv_up_hold) {
            // Still holding Up toward (or past) the nav jump: swallow repeats (flagged or
            // not) without re-arming, so focus never iterates up row by row. This capture
            // handler runs before focused-element handlers, so no element repeats either.
            s.grid_ask_again(tx);
            tx.live_only();
            return true;
        }
        if ev.key == Key::Up && !tx.key_repeat() {
            // Arm everywhere browsing allows it, Settings and title/person pages
            // included (`up_hold_blocked` still excludes the player, modals/sheets
            // and the on-screen keyboard). Already on a top stop: nothing to jump
            // to, stay idle.
            let on_nav = up_at_top_stop(tx.focused());
            if up_fresh_bypasses_gate(s.tv_up_hold, tx.key_repeat(), s.up_hold_blocked(), on_nav) {
                // Arm the hold jump and step this physical keydown exactly once, now:
                // do NOT consume it (directional move below takes the step; no element
                // handler consumes Up — carousels are Left/Right, top-bar entry is Down)
                // and do NOT gate it (the gate section below bypasses the 80 ms floor
                // for exactly this keydown, recording the same accepted-move state).
                // While held, repeats are swallowed above and `poll` jumps at
                // `TV_UP_HOLD`; a quick release is swallowed (`on_key_up`) — its step
                // already happened. Frame clock (`tx.clock()`), not last poll's
                // `s.clock` (see pointer holds).
                s.tv_up_hold = TvUpHold::Tracking { started: tx.clock() };
                tx.wake_after(std::time::Duration::from_secs_f64(TV_UP_HOLD));
                arm_up_jump = true;
            } else {
                s.cancel_up_hold();
            }
        }
        if matches!(ev.key, Key::Up | Key::Down | Key::Left | Key::Right) {
            // Browsing arrows go through the shared gate here in capture (element
            // handlers run after this one and none consume Up/Down — carousels are
            // Left/Right only, top-bar entry is Down only — so directional focus is
            // the single step path). The player owns its seek/volume repeats below
            // and only marks the D-pad press here.
            if s.play.is_none() {
                if arm_up_jump {
                    // Fresh physical Up that armed the hold: record the accepted move
                    // (last-move/repeat/D-pad state) WITHOUT the 80 ms floor check, so
                    // this keydown steps exactly once via directional focus below.
                    // No other element consumes Up, so there is no second step path.
                    let at = tx.input_time().unwrap_or_else(rune::time::now);
                    s.note_accepted_arrow(false, at, tx);
                    tx.wake_after(std::time::Duration::from_secs_f64(TV_UP_HOLD));
                } else if !s.tv_arrow_gate(tx.key_repeat(), tx) {
                    s.grid_ask_again(tx);
                    tx.live_only();
                    return true;
                }
                // An accepted/bypassed Up from below a top stop: if its step lands on
                // one, poll takes the page fully to the top where the ui.rs hook
                // does not (title-back, Live) — see `up_crossing_top`.
                if ev.key == Key::Up && !up_at_top_stop(tx.focused()) {
                    s.up_to_nav_pending = Some(tx.clock());
                }
                let plain = !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt && !ev.mods.shift && !ev.mods.logo;
                // The page shows none of what these change; Rune still commits for a stop that isn't mounted yet.
                if plain && s.grid_arrow(&ev.key, tx) { tx.live_only(); return true; }
            } else {
                s.tv_dpad_at = Some(s.clock);
                tx.wake_after(std::time::Duration::from_millis(16));
            }
        }
        if ev.key == Key::Escape && !tx.key_repeat() { play_tv_sound(s, sound::NAV); }
        if ev.key == Key::Enter && !tx.key_repeat() {
            let plain = !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt && !ev.mods.shift;
            let hold = plain && s.play.is_none() && s.tv_context.is_none() && !s.tv_typing() && s.pin_entry.is_none() && !s.asking()
                && s.menu.is_none() && !s.downloads_open && !s.open.last().is_some_and(|o| o.sources.is_some())
                && s.tv_focus_ctx.as_ref().is_some_and(|ctx| tx.focused() == Some(ctx.key.as_str()));
            if !hold { play_tv_sound(s, sound::SELECT); }
        }
    }
    if ev.key == Key::Escape && !tx.key_repeat() && s.rec.ask.take().is_some() { return true; }
    if s.account_open && !ui::on_tv() && ev.key == Key::Enter && !tx.key_repeat() && tx.focused() == Some("profile-name") { s.save_profile(); return true; }
    #[cfg(engine)]
    if s.play.is_none() && s.multiview.is_some() && ev.key == Key::Escape && !tx.key_repeat() {
        if s.mv_chooser { s.mv_chooser = false; s.settle_multiview(tx); tx.instant(); return true; }
        if s.multiview.as_ref().is_some_and(|m| m.panes.len() <= 1) { s.settle_multiview(tx); tx.instant(); return true; }
    }
    if s.play.is_some() {
        // Player popovers and secondary panels are modal focus traps on every build that can
        // show them: arrows/OK/space belong to the panel, and only transport media keys pass
        // through. Escape is left to the modal so it closes and restores focus to its trigger.
        let panels = s.player_sources || s.player_episodes || s.play.as_ref().is_some_and(|p| p.panels_open());
        // Remote Info (F8 carrier) toggles the stream-stats panel, exactly like the quality
        // badge. It runs before the panel trap so it can also close its own panel; the Sources/
        // Episodes sheets stay modal and keep every key but transport.
        if matches!(ev.key, Key::Function(REMOTE_INFO_FUNCTION)) && ev.mods == rune::Mods::default() && !tx.key_repeat()
            && !s.player_sources && !s.player_episodes {
            if let Some(p) = &mut s.play {
                #[cfg(engine)]
                if p.video.is_some() {
                    p.stats_open = !p.stats_open;
                } else {
                    p.stats_open = false;
                }
                #[cfg(not(engine))]
                { p.stats_open = false; }
                p.player_menu = None;
                p.player_more = false;
            }
            return true;
        }
        if panels {
            if let Key::Media(m) = &ev.key { return media_key_action(s, m, tx); }
            return false;
        }
        #[cfg(engine)]
        if s.mv_can_settle() { s.settle_multiview(tx); }
        #[cfg(engine)]
        if s.multiview.is_some() {
            if ev.key == Key::Escape && !tx.key_repeat() {
                if s.mv_chooser { s.mv_chooser = false; s.settle_multiview(tx); tx.instant(); return true; }
                s.alongside_back(tx);
                return true;
            }
            if let Key::Media(m) = &ev.key { return media_key_action(s, m, tx); }
            return false;
        }
        // Remote Guide (F9 carrier): leave playback for the Live guide. After the panel trap, so
        // an open sheet/panel keeps its keys (close it first, then Guide).
        if matches!(ev.key, Key::Function(REMOTE_GUIDE_FUNCTION)) && ev.mods == rune::Mods::default() && !tx.key_repeat() {
            s.open_live_guide(tx);
            return true;
        }
        let tv = ui::tv_layout();
        if tv {
            let ctrl = ev.mods.ctrl || ev.mods.cmd;
            let (shown, live, playing, t) = {
                let p = s.play.as_ref().unwrap();
                (p.controls_shown(s.clock, p.playing()), p.is_live(), p.playing(), p.time())
            };
            if !shown {
                match &ev.key {
                    Key::Enter => {
                        if !tx.key_repeat() {
                            let was_playing = playing;
                            s.toggle_player();
                            if was_playing {
                                // Pausing from hidden controls raises the control grid on Pause.
                                if let Some(p) = &mut s.play {
                                    p.tv_controls_hidden = false;
                                    p.controls_pinned = true;
                                    p.shown_until = s.clock + 3.0;
                                }
                                tx.focus_when_shown("pause", true);
                            } else if let Some(p) = &mut s.play {
                                p.tv_controls_hidden = false;
                                p.controls_pinned = false;
                                p.shown_until = 0.0;
                            }
                        }
                        return true;
                    }
                    Key::Left | Key::Right if !live => {
                        // Blind seek shows the controls transiently for feedback
                        // (no focus change, not pinned): repeats keep landing here
                        // via the focused-nothing shown branch and keep seeking.
                        if let Some(p) = &mut s.play {
                            p.tv_controls_hidden = false;
                            p.controls_pinned = false;
                            p.shown_until = s.clock + 3.0;
                        }
                        let step = if tx.key_repeat() {
                            s.tv_seek_repeat = s.tv_seek_repeat.saturating_add(1);
                            10.0 * (1.0 + (s.tv_seek_repeat / 4) as f64).min(6.0)
                        } else {
                            s.tv_seek_repeat = 0;
                            10.0
                        };
                        let at = if matches!(ev.key, Key::Left) { t - step } else { t + step };
                        s.seek_to(at);
                        return true;
                    }
                    // In a live stream Down goes to what else is on, as a remote's channel keys do; the rest raise the
                    // controls.
                    Key::Down | Key::PageUp | Key::PageDown if live => {
                        if !tx.key_repeat() { s.open_on_now("pause", tx); }
                        return true;
                    }
                    Key::Up | Key::Down | Key::Left | Key::Right => {
                        if let Some(p) = &mut s.play {
                            p.tv_controls_hidden = false;
                            p.controls_pinned = true;
                            p.shown_until = s.clock + 3.0;
                        }
                        tx.focus_when_shown("pause", true);
                        return true;
                    }
                    Key::Escape => {
                        let back_key = s.player_exit_key();
                        s.stop(tx);
                        tx.focus_when_shown(back_key, true);
                        return true;
                    }
                    Key::Media(m) => return media_key_action(s, m, tx),
                    Key::ContextMenu if !tx.key_repeat() => {
                        if let Some(p) = &mut s.play {
                            p.tv_controls_hidden = false;
                            p.controls_pinned = true;
                            p.shown_until = s.clock + 3.0;
                        }
                        tx.focus_when_shown("pause", true);
                        return true;
                    }
                    Key::Text(k) if !ctrl && !tx.key_repeat() && (k == " " || k.eq_ignore_ascii_case("k")) => {
                        s.toggle_player();
                        return true;
                    }
                    Key::Text(k) if !ctrl && k.eq_ignore_ascii_case("f") => {
                        tx.instant();
                        s.set_full_screen(!s.fullscreen, tx);
                        return true;
                    }
                    _ => return false,
                }
            } else {
                match &ev.key {
                    Key::Escape => {
                        // Back hides the visible controls first; the next Back stops playback.
                        if let Some(p) = &mut s.play {
                            p.controls_pinned = false;
                            p.shown_until = 0.0;
                            p.tv_controls_hidden = true;
                        }
                        tx.blur();
                        return true;
                    }
                    Key::Left | Key::Right => match tx.focused() {
                        // TV D-pad: focused seek uses Left/Right ±10 s (hold to accelerate);
                        // Down moves to Play/Pause in the row under it.
                        Some("seek") => {
                            let step = if tx.key_repeat() {
                                s.tv_seek_repeat = s.tv_seek_repeat.saturating_add(1);
                                10.0 * (1.0 + (s.tv_seek_repeat / 4) as f64).min(6.0)
                            } else {
                                s.tv_seek_repeat = 0;
                                10.0
                            };
                            let at = if matches!(ev.key, Key::Left) { t - step } else { t + step };
                            s.seek_to(at);
                            if let Some(p) = &mut s.play { p.shown_until = s.clock + 3.0; }
                            return true;
                        }
                        Some("volume-slider") => {
                            if let Some(p) = &mut s.play { p.adjust_volume(Some(if matches!(ev.key, Key::Left) { -0.05 } else { 0.05 })); }
                            return true;
                        }
                        None if live && s.play.as_ref().is_none_or(|p| p.live_span(s.clock).is_none()) => {
                            if let Some(p) = &mut s.play { p.shown_until = s.clock + 3.0; }
                            tx.focus_when_shown("pause", true);
                            return true;
                        }
                        None => {
                            let step = if tx.key_repeat() {
                                s.tv_seek_repeat = s.tv_seek_repeat.saturating_add(1);
                                10.0 * (1.0 + (s.tv_seek_repeat / 4) as f64).min(6.0)
                            } else {
                                s.tv_seek_repeat = 0;
                                10.0
                            };
                            s.seek_to(if matches!(ev.key, Key::Left) { t - step } else { t + step });
                            return true;
                        }
                        // A transport control has focus: directional move proceeds;
                        // refresh the shown window (poll's focus pin is the backstop).
                        _ => {
                            if let Some(p) = &mut s.play { p.shown_until = s.clock + 3.0; }
                            return false;
                        }
                    },
                    Key::Down if tx.focused() == Some("seek") => {
                        if let Some(p) = &mut s.play { p.shown_until = s.clock + 3.0; }
                        tx.focus_when_shown("pause", true);
                        return true;
                    }
                    Key::Up | Key::Down if tx.focused().is_none() => {
                        if let Some(p) = &mut s.play { p.shown_until = s.clock + 3.0; }
                        tx.focus_when_shown("pause", true);
                        return true;
                    }
                    Key::Enter if tx.focused().is_none() => {
                        if !tx.key_repeat() { s.toggle_player(); }
                        return true;
                    }
                    Key::PageUp | Key::PageDown if live => { s.open_on_now("pause", tx); return true; }
                    Key::ContextMenu if !tx.key_repeat() => {
                        if let Some(p) = &mut s.play {
                            p.controls_pinned = true;
                            p.shown_until = s.clock + 3.0;
                        }
                        tx.focus_when_shown("pause", true);
                        return true;
                    }
                    Key::Media(m) => return media_key_action(s, m, tx),
                    Key::Text(k) if !ctrl && !tx.key_repeat() && (k == " " || k.eq_ignore_ascii_case("k")) => {
                        s.toggle_player();
                        return true;
                    }
                    Key::Text(k) if !ctrl && k.eq_ignore_ascii_case("f") => {
                        tx.instant();
                        s.set_full_screen(!s.fullscreen, tx);
                        return true;
                    }
                    // Under a live stream's controls is what else is on.
                    Key::Down if live && !matches!(tx.focused(), Some("player-back" | "quality" | "stream-info" | "retry-playback" | "in-use-leave" | "in-use-take" | "error-streams" | "error-on-now" | "error-game")) => {
                        let from = tx.focused().unwrap_or("pause").to_string();
                        if !tx.key_repeat() { s.open_on_now(&from, tx); }
                        return true;
                    }
                    // Up/Down with a transport control focused: directional move
                    // proceeds; refresh the shown window (poll's focus pin backstops).
                    Key::Up | Key::Down => {
                        if let Some(p) = &mut s.play { p.shown_until = s.clock + 3.0; }
                        return false;
                    }
                    _ => return false,
                }
            }
        }
        let mut toggle = false;
        {
            let p = s.play.as_mut().unwrap();
            // On a phone, arrows and OK seek and pause while the controls are hidden, then move
            // between and press them (the TV path above handles TV layout both natively and in
            // the JASKTV_TV desktop override).
            #[cfg(target_os = "android")]
            let hidden = !p.controls_shown(s.clock, p.playing());
            // A phone tap-hide sets `tv_controls_hidden`; any hardware key that wakes the
            // controls must clear it or the focused pause/seek controls can never remount.
            // Escape is excluded: it still leaves/stops playback rather than waking chrome.
            #[cfg(target_os = "android")]
            if hidden && !matches!(ev.key, Key::Escape) {
                p.tv_controls_hidden = false;
                p.controls_pinned = false;
            }
            p.shown_until = s.clock + 3.0;
            let t = p.time();
            #[cfg(target_os = "android")]
            if !hidden && matches!(&ev.key, Key::Left | Key::Right | Key::Enter) { return false; }
            // The Tracks/Speed menu rows take arrow focus; don't let arrows seek/volume over it.
            if p.player_menu.is_some_and(|m| m != PlayerMenu::Volume) && matches!(&ev.key, Key::Left | Key::Right | Key::Up | Key::Down) { return false; }
            let ctrl = ev.mods.ctrl || ev.mods.cmd;
            match &ev.key {
                #[cfg(target_os = "android")]
                Key::Enter if !tx.key_repeat() => { toggle = true; }
                // A TV remote has its own volume keys: there Up and Down move between the player's buttons.
                #[cfg(not(target_os = "android"))]
                Key::Up => { p.adjust_volume(Some(0.05)); return true; }
                #[cfg(not(target_os = "android"))]
                Key::Down => { p.adjust_volume(Some(-0.05)); return true; }
                Key::Media(m) => return media_key_action(s, m, tx),
                Key::Text(k) if !ctrl && k.eq_ignore_ascii_case("m") => { p.adjust_volume(None); return true; }
                Key::Escape if s.player_sources || s.player_episodes => { s.dismiss_sources(); return true; }
                Key::Escape if p.panels_open() => { p.close_panels(); return true; }
                Key::Escape => { if s.small { s.set_small(false, tx); } else if s.fullscreen { tx.instant(); s.set_full_screen(false, tx); } else { s.stop(tx); } return true; }
                Key::Text(k) if !ctrl && !tx.key_repeat() && (k == " " || k.eq_ignore_ascii_case("k")) => { toggle = true; }
                Key::Text(k) if !ctrl && k.eq_ignore_ascii_case("f") => { tx.instant(); s.set_full_screen(!s.fullscreen, tx); return true; }
                Key::Text(k) if !ctrl && !tx.key_repeat() && k.eq_ignore_ascii_case("c") && p.is_live() => { s.open_on_now("player-on-now", tx); return true; }
                Key::End if p.is_live() => { s.go_live(); return true; }
                Key::PageUp | Key::PageDown if p.is_live() => { s.open_on_now("pause", tx); return true; }
                // Channel keys off live fall through (no seek/scroll claim here, as before).
                #[cfg(target_os = "android")]
                Key::ContextMenu if !tx.key_repeat() => { tx.focus("pause", true); return true; }
                Key::Left => { s.seek_to(t - 10.0); return true; }
                Key::Right => { s.seek_to(t + 10.0); return true; }
                _ => return false,
            }
        }
        if toggle {
            s.toggle_player();
            #[cfg(target_os = "android")]
            tx.focus("pause", true);
            return true;
        }
    }
    // TV long-press (hold OK ~550 ms) and the remote Menu/Context key. Only starts on a control
    // that attached a context target; a short release sends one synthetic Return so the normal
    // primary press runs, while repeats during the hold are consumed.
    if ui::tv_layout() && s.play.is_none() {
        let blocked = s.tv_typing() || s.pin_entry.is_some() || s.asking() || s.tv_context.is_some() || s.menu.is_some()
            || s.downloads_open || s.open.last().is_some_and(|o| o.sources.is_some());
        if !blocked {
            let plain = ev.mods == rune::Mods::default();
            if matches!(ev.key, Key::ContextMenu) || (matches!(ev.key, Key::Function(10)) && ev.mods.shift && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd) {
                if s.tv_focus_ctx.as_ref().is_some_and(|ctx| tx.focused() == Some(ctx.key.as_str())) && s.open_held(tx) {
                    return true;
                }
            }
            if ev.key == Key::Enter && plain {
                // Repeat of a hold already in flight, fired, or cancelled by an arrow/focus
                // move (`tv_long_fired` latch): consume, never start a second hold.
                if s.tv_ok_down.is_some() || s.tv_long_fired { return true; }
                if s.tv_focus_ctx.as_ref().is_some_and(|ctx| tx.focused() == Some(ctx.key.as_str())) {
                    if let Some(ctx) = &s.tv_focus_ctx {
                        // Frame clock, not last poll's `s.clock` (see `pointer_hold_start`).
                        s.tv_ok_down = Some((tx.clock(), ctx.key.clone()));
                    }
                    // As in `pointer_hold_start`: do not reset a pointer hold that already
                    // fired and is awaiting its release.
                    if s.tv_pointer_hold.is_none() { s.tv_long_fired = false; }
                    tx.wake_after(std::time::Duration::from_millis(16));
                    return true;
                }
            } else if s.tv_ok_down.is_some() {
                // Another key took over mid-hold: cancel the hold but latch it, so OS
                // repeats of the still-held OK cannot start a fresh hold afterwards.
                s.tv_ok_down = None;
                s.tv_long_fired = true;
                s.tv_hold_ring = None;
            }
        }
    }
    if matches!(&ev.key, Key::Escape) && s.pin_entry.take().is_some() { return true; }
    // A channel's streams, listed over a search's results or Live TV.
    if matches!(&ev.key, Key::Escape) && s.live.listing() && s.play.is_none() && s.live_back(tx) { return true; }
    // From the results to the keys, and from the keys out of the search. A menu or panel over them closes first.
    if matches!(&ev.key, Key::Escape) && ui::tv_finding(s) && s.play.is_none() && s.tv_context.is_none() && s.menu.is_none() && !s.downloads_open && !s.syncing_open && !s.account_open && !s.files_open() && !s.asking() {
        if tx.focused().is_some_and(|k| !k.starts_with("kb-") && !k.starts_with("tv-kb") && !k.starts_with("nav-")) { tx.focus("kb-a", true); } else { s.leave_tv_search(tx); }
        return true;
    }
    if matches!(&ev.key, Key::Escape) && s.tv_typing() {
        if s.tv_keyboard_system {
            s.tv_keyboard_system = false;
            tx.focus("kb-a", true);
            return true;
        }
        // Let the modal TV keyboard dismiss itself and restore focus to its trigger.
        return false;
    }
    if matches!(&ev.key, Key::Escape) && s.setup.is_some() && !s.show_sign_in {
        if !tx.key_repeat() { s.setup_back(tx); }
        return true;
    }
    if matches!(&ev.key, Key::Escape) && s.show_sign_in && !s.scanning_qr {
        if !tx.key_repeat() { s.sign_in_back(tx); }
        return true;
    }
    #[cfg(target_os = "android")]
    if matches!(&ev.key, Key::Escape) && s.scanning_qr { s.stop_qr_scan(); s.account_note = None; s.sign_in_note = None; return true; }
    if s.dest.is_live_page() && matches!(&ev.key, Key::Escape) && (!s.search_open || s.live.listing()) {
        if s.live.close_picker() { tx.instant(); return true; }
        if s.open.is_empty() && (s.close_week_game(tx) || s.live_back(tx)) { return true; }
    }
    // Back while the season picker is still loading: there is no modal trap yet (it waits for
    // the source cards to autofocus), so handle it here instead of falling through to activity exit.
    if matches!(&ev.key, Key::Escape) && s.show_season_download_open && s.show_season_sources.is_none() {
        s.close_season_download();
        tx.focus_when_shown("show-src-download-season", true);
        return true;
    }
    // Leave Escape, focus and activation to Rune's modal before the page shortcuts see them: the
    // per-episode Sources sheet, the show overview, the downloads popover, dropdowns, context
    // menu and TV keyboard are all modals now, so Escape/Back dismisses (and restores focus)
    // there instead of exiting the page or, on Android, the app.
    if s.open.last().is_some_and(|o| o.sources.is_some()) || s.show_sources_open || s.show_season_download_open
        || s.downloads_open || s.syncing_open || s.account_open || s.files_open() || s.menu.is_some() || s.tv_context.is_some() || s.tv_typing() || s.pin_entry.is_some() || s.asking() { return false; }
    if matches!(&ev.key, Key::Escape) && s.search_open && s.open.is_empty() { s.close_search(tx); return true; }
    // Desktop inline search: Escape clears the query and drops focus in one press so arrows
    // leave the field instead of staying trapped in the text editor.
    if matches!(&ev.key, Key::Escape) && (tx.focused() == Some("search") || tx.focused_path().is_some_and(|p| p.split('/').any(|k| k == "search"))) {
        s.query = TextEdit::new("");
        tx.blur();
        return true;
    }
    // A computer's were looked for before all this (`on_key`).
    if !ui::desktop_layout() { if let Some(done) = ui::shortcuts::press(s, ev, tx) { return done; } }
    match &ev.key {
        // Remote Guide (F9 carrier, see REMOTE_GUIDE_FUNCTION): works from any browse page;
        // modals above already returned false, so an open sheet/keyboard keeps its keys.
        // PageUp/PageDown deliberately have no arm here: browsing keeps Rune's scroll fallthrough.
        Key::Function(REMOTE_GUIDE_FUNCTION) if ev.mods == rune::Mods::default() && !tx.key_repeat() => { s.open_live_guide(tx); true }
        Key::Escape if !s.open.is_empty() => { s.back(tx); true }
        Key::Escape if !s.query.text.is_empty() => { s.query = TextEdit::new(""); true }
        Key::Escape if s.personal_collection.is_some() => { s.back(tx); true }
        // Only with nothing else over the Library: a player or title page takes Back first.
        Key::Escape if s.dest == Dest::Library && !tx.key_repeat() && s.rec.open.take().is_some() => true,
        Key::Escape if s.dest == Dest::Settings && !tx.key_repeat() && s.settings_back(tx) => true,
        _ => { tx.wake_after(std::time::Duration::from_millis(150)); false }
    }
}

/// Whether the opt-in extended diagnostic fixture applies: stage C only, and only
/// with `JASKTV_DIAG_EXT=1` exactly (trimmed). Pure so the gate is unit-testable.
fn diag_ext_applies(stage: char, raw: Option<&str>) -> bool {
    stage == 'c' && raw.is_some_and(|v| v.trim() == "1")
}

fn diag_ext_requested() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    let raw = std::env::var("JASKTV_DIAG_EXT").ok();
    #[cfg(target_os = "android")]
    let raw = raw.or_else(|| crate::android::system_property("debug.jasktv.diagext"));
    #[cfg(target_arch = "wasm32")]
    let raw: Option<String> = None;
    diag_ext_applies(stage(), raw.as_deref())
}

/// Inert Continue-watching entries for the extended fixture: the first `n` cards as
/// never-played Watching rows (`play: None` — pressing one opens the title shell,
/// so no backend/player/network is involved). Pure for testing.
fn diag_ext_watching(cards: &[Card], n: usize) -> Vec<Watching> {
    cards.iter().take(n).enumerate().map(|(i, card)| Watching {
        key: format!("diag-watch-{i}"),
        identity: card.key.clone(),
        name: card.title.clone(),
        card: card.clone(),
        ..Default::default()
    }).collect()
}

/// A deterministic fixture Home for the diagnostic static stages (C/D/F/G): featured titles and
/// three shelves with enough cards to exercise the Home/List layout. `ext` (stage C +
/// `JASKTV_DIAG_EXT=1` only) adds a 20-card `diag-long` posters shelf so the >12-item
/// virtual shelf paths (vertical Discovery + horizontal virtual_cols) are exercisable;
/// the default 8/12/12 shelves are unchanged either way. `with_art` (stage D only)
/// points poster/backdrop at fixed TMDB paths served through the external core's `/img` proxy
/// (`JASKTV_SERVER`); unreachable or wrong paths simply leave placeholders, while the foreground
/// image-request path still runs. Titles are generic on purpose (footprint, not content).
fn synthetic_home(show: bool, with_art: bool, ext: bool) -> Home {
    const POSTERS: [&str; 6] = [
        "/9GK7adHYeDvHkCSEqAvQNLV5Uge.jpg", "/d5iIlFn5s0ImszYzBPb8JPIfbXD.jpg",
        "/f89U3ADr1oiB1s9GkdPOEpXUk5H.jpg", "/q6y0Go1tsGEsmtFryDOJo3dEmqu.jpg",
        "/arw2vcBveWOVZr6pxd9XTd1TdQa.jpg", "/saHP97rTPS5eLmrLQEcANmKrsFl.jpg",
    ];
    const BACKDROPS: [&str; 4] = [
        "/s3TBrRGB1iav7gFOCNx3H31MoES.jpg", "/hqkIcbrOHL86UncnHIsHVcVmzue.jpg",
        "/i6gG8SRYZ5dRuBJeW6Xas7nBYPn.jpg", "/nBNZadXqJSdt05SHLqgT0HuC5GmO.jpg",
    ];
    let mut n = if show { 100usize } else { 0 };
    let card = |n: usize| Card {
        key: format!("{}:{}", if show { "show" } else { "movie" }, 900_000 + n),
        title: format!("Diagnostic title {}", n + 1),
        poster: with_art.then(|| POSTERS[n % POSTERS.len()].to_string()),
        backdrop: with_art.then(|| BACKDROPS[n % BACKDROPS.len()].to_string()),
        year: Some(2000 + (n % 25) as i64),
        rating: Some(5.0 + (n % 5) as f64),
        tmdb: Some(900_000 + n as i64),
        show,
        quality: 200,
        genres: vec!["Drama".to_string()],
        added: 1_000 - n as i64,
        ..Default::default()
    };
    let featured: Vec<Card> = (0..3).map(|_| { let c = card(n); n += 1; c }).collect();
    let mut shelf = |id: &str, title: &str, style: &str, count: usize| {
        let items: Vec<Card> = (0..count).map(|_| { let c = card(n); n += 1; c }).collect();
        Shelf { id: id.to_string(), title: title.to_string(), style: style.to_string(), items: items.into() }
    };
    let mut shelves = vec![
        shelf("diag-wide", "Diagnostic wide shelf", "wide", 8),
        shelf("diag-posters", "Diagnostic poster shelf", "posters", 12),
        shelf("diag-more", "Diagnostic more titles", "posters", 12),
    ];
    if ext { shelves.push(shelf("diag-long", "Diagnostic long shelf", "posters", 20)); }
    let all: Vec<Card> = shelves.iter().flat_map(|sh| sh.items.iter().cloned()).collect();
    Home { featured, shelves, all_title: "All diagnostic titles".to_string(), catalogue_ready: true, all, owned: vec![], cached: false }
}

/// Diagnostic-stage setup (temporary; stage `h` keeps the stock setup untouched): A/B mount the
/// window only, C the static fixture page, D C + foreground artwork via the external core, E the
/// stock networking loads with artwork off and no embedded core, F/G the static client over an
/// embedded core (catalogue off in F, on in G — see `rust/core`). No `ImageCache` is created
/// where artwork is off, and a saved manual server in prefs is ignored (use `JASKTV_SERVER`).
fn setup_diagnostic(s: &mut State, waker: Waker, st: char) {
    s.waker = Some(waker.clone());
    if matches!(st, 'c' | 'd' | 'f' | 'g') {
        let with_art = st == 'd';
        // Extended fixture (stage C + JASKTV_DIAG_EXT=1 only): the 20-card long
        // shelf above plus 14 inert Continue items (>12, so the Continue shelf
        // virtualizes too). No network/player is involved anywhere in stage C.
        let ext = diag_ext_requested();
        s.homes = [Some(synthetic_home(false, with_art, ext)), Some(synthetic_home(true, with_art, ext))];
        if ext {
            if let Some(home) = &s.homes[0] {
                s.watching = diag_ext_watching(&home.all, 14);
            }
        }
    }
    match st {
        'd' => {
            let limits = rune::ImageLimits::new().with_gpu_only(gpu_only()).with_first_frame_only(true);
            s.images.cache = Some(ImageCache::new(waker).with_default_limits(limits));
            #[cfg(not(target_arch = "wasm32"))]
            net::start();
        }
        'e' => {
            #[cfg(not(target_arch = "wasm32"))]
            net::start();
            s.load_playlists();
            s.load_settings_keys();
            for i in 0..2 { s.load_home(i, s.clock); }
            // `/api/library` carries watching (and asks for downloads itself, §9.1), so
            // stage E does not fire the duplicate `/api/watching` startup request.
            s.load_library();
            s.load_owned();
        }
        'f' | 'g' => {
            #[cfg(not(target_arch = "wasm32"))]
            net::start();
        }
        _ => {}
    }
}

/// The door `main.rs` opens on Windows, where the app is a library beside a small exe.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "C" fn jasktv_start() {
    // A crash says in the log where it was. Before any other thread is there to read it.
    if std::env::var_os("RUST_BACKTRACE").is_none() { unsafe { std::env::set_var("RUST_BACKTRACE", "1"); } }
    start();
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    // The website opens its scenes itself (demo.rs).
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    if demo::waits() { return; }
    launch();
}

/// Registers the app's quit hooks: flush pending sound, and leave any open room before exit. On Android the final
/// Activity destruction skips Rune's quit cleanup, so `on_quit` itself does a short synchronous bounded leave there;
/// on desktop `on_quit_cleanup` holds the event loop until core has answered or its own budget ran out, except for an
/// OS session end (which skips `on_quit_cleanup`), where `on_quit` sends a short bounded leave itself.
pub(crate) fn with_quit_hooks(app: App<State>) -> App<State> {
    app.on_quit(|s: &mut State, tx: &mut Tx| {
        #[cfg(target_os = "android")]
        {
            rooms::close_for_quit(s);
            let _ = tx;
        }
        #[cfg(target_arch = "wasm32")]
        rooms::close_for_exit(s, tx);
        #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
        {
            // Rune skips `on_quit_cleanup` for `QuitReason::SessionEnd`, so leave now while the process still runs.
            if rune::session_ending() { rooms::close_for_session_end(s); }
            let _ = tx;
        }
        // A volume change still inside poll's coalescing window must not die with the process.
        s.flush_volume();
        // The film being played too, or it couldn't start again at once.
        #[cfg(engine)]
        {
            if let Some(v) = s.play.as_ref().and_then(|p| p.video.as_ref()) { let _ = v.reading(); }
            film::keep_all();
        }
    })
    .on_quit_cleanup(rooms::QUIT_CLEANUP_WAIT, rooms::quit_cleanup)
}

pub(crate) fn launch() {
    #[cfg(any(target_os = "macos", feature = "mpv"))]
    mac::init();
    #[cfg(all(target_os = "linux", feature = "mpv"))]
    if !linux::first() { return; }
    startup::begin();
    #[cfg(windows)]
    if !tray::first() { return; }
    #[cfg(all(windows, feature = "heapprof"))]
    heapprof::start();
    #[cfg(windows)]
    tray::keep_log();
    // Android diagnostics first, before `App::new`/any GPU init: forward `debug.jasktv.*` system
    // properties to the env vars Rune/wgpu read (`setprop` before launch; inert when unset).
    #[cfg(target_os = "android")]
    crate::android::forward_diag_env();
    #[cfg(target_os = "android")]
    crate::android::hear_others();
    if stage() != 'h' { eprintln!("jasktv: stage {} diagnostic launch", stage()); }
    // The blur behind glass is compiled on the phone, and Rune only readies its shader compiler when it meets an
    // app's own shader. Unless that is on the first page, the blur fails to compile and glass stays black.
    #[cfg(target_os = "android")]
    rune::wgpu::register_wgsl_compiler();
    #[cfg(target_os = "android")]
    rune::android::set_decoder(decode_qr_gray);
    // Desktop/tooling phone-layout test (JASKTV_PHONE=1, as in ui.rs `forced_phone`): start at a
    // phone logical size with a small minimum so the window can actually be sized like a phone
    // (~412x915); the 960x600 desktop minimum would otherwise forbid it. Inert on Android/web,
    // where the activity/canvas owns the size, and when JASKTV_TV selects the TV layout instead.
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    let phone_test = std::env::var("JASKTV_PHONE").is_ok_and(|v| v != "0")
        && !std::env::var("JASKTV_TV").is_ok_and(|v| !v.is_empty() && v != "0");
    #[cfg(any(target_os = "android", target_arch = "wasm32"))]
    let phone_test = false;
    // Forced-TV desktop test (JASKTV_TV, truthiness exactly as ui.rs `forced_tv`:
    // present, non-empty, != "0" — `ui::tv_layout()` is that predicate off Android
    // and always false on Android/wasm, so this is inert there): the interactive
    // harness drives a 960x540pt viewport at scale 2, and the desktop 600pt height
    // minimum would clamp it. Phone keeps its small minimum; otherwise 960x600.
    let tv_test = ui::tv_layout();
    let mut spec = if phone_test {
        AppSpec::without_init("zedTV", (412.0, 915.0), ui::view)
    } else {
        AppSpec::without_init("zedTV", (1440.0, 900.0), ui::view)
    };
    spec.min_size = Some(if phone_test { (320.0, 480.0) } else if tv_test { (960.0, 540.0) } else { small::LEAST });
    spec.setup = Some(|s: &mut State, waker: Waker| {
        s.enter();
        // Rendering-relevant prefs for a Fire TV diagnostic launch (`debug.jasktv.diag=1`), no secrets
        // (no server address/secret or API keys). The applied UI scale follows in `on_ready`.
        #[cfg(target_os = "android")]
        if crate::android::diag_enabled() {
            eprintln!(
                "jasktv-diag: prefs size={} glass={} background={} background_chosen={} effective_background={} reduce_motion={} card_grow={:?} match_frame_rate={} stage={}",
                s.prefs.size, s.prefs.glass, s.prefs.background, s.prefs.background_chosen,
                s.prefs.effective_background(ui::tv_layout()), s.prefs.reduce_motion, s.prefs.card_grow, s.prefs.match_frame_rate, stage()
            );
        }
        if stage() != 'h' { setup_diagnostic(s, waker, stage()); return; }
        s.waker = Some(waker);
        startup::mark("app.setup");
        #[cfg(not(target_arch = "wasm32"))]
        net::start();
        startup::mark("app.core");
        #[cfg(linked)]
        if devices::linked() { devices::start(s); }
        // Started into the tray: nothing for a window until there is one.
        #[cfg(windows)]
        if tray::asleep() { s.check_account(); return; }
        fill(s);
    });
    spec.poll = Some(poll);
    let app = App::new(spec)
        .titlebar(Titlebar::new(40.0).controls(!phone_test))
        // Android exo fast path: the Media3 SurfaceView sits under RuneView and video shows
        // through only when Rune's surface can composite alpha. Browsing roots paint opaque
        // fills over the whole viewport, so this is visually identical there; Android-only.
        .transparent(cfg!(target_os = "android"))
        // The pages are dark whatever the system theme: on a phone in light mode the clock and icons over them
        // were drawn black on black.
        .color_scheme(rune::ColorScheme::Dark)
        .on_open_url(|s: &mut State, url: &str, tx: &mut Tx| s.accept_open_url(url, tx))
        .on_key_capture(on_key).on_key_up_capture(on_key_up);
    // Hardware mediatransport keys (keyboard ⏯/⏭/⏮ and TV remotes) arrive as Key::Media in on_key.
    #[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
    let app = app.media_keys();
    let app = with_quit_hooks(app.on_focus(|s: &mut State, focused: bool, tx: &mut Tx| {
            #[cfg(linked)]
            devices::focus(s, focused);
            #[cfg(windows)]
            { s.telling.front = focused; }
            if focused && s.play.is_none() { s.stir(tx); }
        }));
    // Astra P0 sequence trace (`trace.rs`): hooks registered only when `JASKTV_TRACE=1` /
    // `debug.jasktv.trace=1`, so the disabled path costs one `OnceLock` load and no clocks.
    let app = if crate::trace::enabled() {
        app.on_frame_observation_when(rune::FrameGate::new(true), crate::trace::on_observation)
            .on_window_key(crate::trace::on_window_key)
    } else {
        app
    };
    // Android live-inspect opt-in, tooling builds only: `adb shell setprop debug.jasktv.inspect
    // localabstract:rune-inspect` before launch, then `adb forward tcp:9222 localabstract:rune-inspect`.
    // Bypasses RuneActivity's debuggable-gated Intent extra; stock builds without `tooling` compile
    // this out, and Rune itself binds only with rune/tooling and only strict loopback endpoints.
    #[cfg(all(target_os = "android", feature = "tooling"))]
    let app = match crate::android::system_property("debug.jasktv.inspect") {
        Some(endpoint) => {
            eprintln!("jasktv: inspect socket requested at {endpoint}");
            app.inspect_socket(endpoint)
        }
        None => app,
    };
    // The exe's own icon (build.rs embeds assets/jasktv.ico as resource 1) on the window and the taskbar.
    #[cfg(windows)]
    rune::set_app_icon_resource(1);
    #[cfg(windows)]
    let app = tray::attach(app);
    #[cfg(windows)]
    let app = app.on_rest(|_, _| { jasktv_core::at_rest(); false });
    #[cfg(all(not(target_os = "android"), not(target_arch = "wasm32")))]
    let app = { let app = app.on_placement(place::moved); if let Some(last) = place::last() { app.window_placement(last) } else { app } };
    let handle = app.handle();
    let ready = handle.clone();
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    let scene = demo::started(handle.clone());
    let app = app.init(move || {
        #[cfg(all(target_arch = "wasm32", feature = "demo"))]
        demo::enter(scene);
        let (prefs, prefs_note) = prefs::Prefs::load_checked();
        startup::mark("app.prefs");
        // Seed the atomic glass setting before the first view builds any materials.
        ui::set_glass(prefs.glass);
        startup_state(handle, prefs, prefs_note)
    })
    .on_ready(move |_| {
        // The desktop app's scale: the screen's width over 1500 points, between 1 and 1.4.
        #[cfg(not(target_arch = "wasm32"))]
        let width = rune::displays().into_iter().find(|d| d.primary).map(|d| d.size.0 as f64 / d.scale.max(1.0));
        // In a browser: the screen's width in CSS pixels.
        #[cfg(target_arch = "wasm32")]
        let width = web_sys::window().and_then(|w| w.screen().ok()).and_then(|s| s.width().ok()).map(f64::from);
        // Automatic is 1.0 on Android and in the TV/phone layout previews (see apply_size);
        // elsewhere the desktop fit-to-width scale. The display-width formula must not run
        // on Android: Fire TV's width there produced ~1.28 and clipped the TV layout.
        let zoom = if cfg!(target_os = "android") || ui::on_tv() || ui::forced_phone() {
            1.0
        } else {
            width.map(fit_to).unwrap_or(1.0)
        };
        ready.update(move |s, tx| {
            s.enter();
            tx.instant();
            s.fit_zoom = zoom;
            s.apply_size();
            // Cold-entry focus: the selected destination tab/sidebar row. It is asked for once
            // here, not via autofocus on the row itself, so losing focus inside a page can't
            // teleport the next arrow back to the chrome.
            let key = match s.dest {
                Dest::Settings => "nav-settings".to_string(),
                _ => format!("nav-{}", Dest::ALL.iter().position(|&x| x == s.dest).unwrap_or(0)),
            };
            // On a computer the arrows begin on the page instead (ui/shortcuts.rs).
            if !s.welcome_shown() && !s.show_sign_in && !s.search_open && !ui::desktop_layout() { tx.focus_when_shown(key, true); }
        })
    });
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    demo::open(app, scene);
    #[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
    app.run();
}

/// The desktop app's own scale on a screen `width` points wide.
fn fit_to(width: f64) -> f32 { (width / 1500.0).clamp(1.0, 1.4) as f32 }

/// The same before there is a window to ask Rune about its screens: the first frame is built at the size it stays, and its
/// pictures are asked for once.
#[cfg(windows)]
fn fit_first() -> f32 {
    #[link(name = "user32")]
    unsafe extern "system" { fn GetSystemMetrics(index: i32) -> i32; }
    // SAFETY: takes a number and returns one; 0 is the first screen's width.
    let width = f64::from(unsafe { GetSystemMetrics(0) });
    fit_to(width / f64::from(rune::primary_display_scale().unwrap_or(1.0)).max(1.0))
}

/// What a window needs before its first frame: at the start, and each time one opens again after the app was in the tray.
fn fill(s: &mut State) {
    #[cfg(windows)]
    if s.fit_zoom == 1.0 && !ui::on_tv() && !ui::forced_phone() { s.fit_zoom = fit_first(); s.apply_size(); }
    // Posters keep only their small encoded bytes once they're on the GPU (decoded again if a texture is lost),
    // so hundreds of them don't hold hundreds of MB of pixels in system memory.
    let limits = rune::ImageLimits::new().with_gpu_only(gpu_only()).with_first_frame_only(true);
    if let Some(waker) = s.waker.clone() { s.images.cache = Some(ImageCache::new(waker).with_default_limits(limits)); }
    // What `Images` keeps stays on the graphics card too. Rune frees a picture as soon as nothing draws it otherwise, and each
    // switch of tabs decoded a page of them again. Not on a phone or a TV, whose graphics memory is the system's.
    #[cfg(windows)]
    ImageCache::set_gpu_budget(Some(rune::GpuBudget { resident: prune_limits().0, volatile: 0 }));
    if !s.prefs.server_base.is_empty() {
        net::set_manual(s.prefs.server_base.clone(), s.prefs.server_secret.clone());
        s.server_addr_edit = TextEdit::new(s.prefs.server_base.clone());
        s.server_secret_edit = TextEdit::new(s.prefs.server_secret.clone()).secure();
    }
    s.load_playlists();
    s.load_settings_keys();
    // Restore a captured playback session after the embedded core has loaded its catalogue.
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(resume) = std::env::var("JASKTV_RESUME") {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&resume) {
            if let Ok(play) = serde_json::from_value::<Playing>(v["play"].clone()) {
                s.resume_on_start = Some((play, v["paused"].as_bool().unwrap_or(false)));
            }
        }
    }
    // For looking at a screen without clicking to it: JASKTV_START=title:movie:<tmdb> or sources:show:<tmdb>:<s>:<e>.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(start) = launch_option("START") {
        // play:<seconds>:<media key> opens the player straight on that file.
        if let Some(rest) = start.strip_prefix("play:") {
            if let Some((at, key)) = rest.split_once(':') {
                let ms = at.parse::<f64>().map(|a| (a * 1000.0) as i64).ok();
                s.play(Playing { media_key: key.to_string(), title: "Test".into(), start: ms, ..Default::default() }, vec![]);
            }
        }
        // profiles opens the account menu, profiles:new the form in it.
        if start.starts_with("profiles") { s.account_open = true; if start.ends_with(":new") { s.profile_edit = Some(ProfileEdit::new(None, 1)); } }
        // devices:busy, devices:cast and devices:player show others watching; devices:remote-<tv|tab|film|old> the remote for one; inuse:<theirs|mine> the player when they have the stream; waits:<ended|others|free|unknown> when the provider refuses it; taken:<..> when they took it.
        #[cfg(linked)]
        if let Some(what) = start.strip_prefix("devices:") {
            if what == "player" { s.play(Playing { title: "Dune: Part Two".into(), media_key: "movie|none|1".into(), ..Default::default() }, vec![]); }
            devices::sample(s, what == "cast", what == "player", what.strip_prefix("remote-"));
        }
        if let Some((what, whose)) = start.split_once(':').filter(|(w, _)| matches!(*w, "inuse" | "taken" | "waits")) {
            let who = serde_json::json!({ "id": "x", "name": "Mankaran", "colour": 3 });
            if what == "waits" {
                s.play(Playing { title: "Dune: Part Two".into(), media_key: "movie|none|1".into(), ..Default::default() }, vec![]);
                let ended = (whose == "ended").then(|| in_use::Ended { name: "DESKTOP".into(), here: false, seconds: 40.0, usual: Some(302.0), live: false, read: false });
                let now = s.clock;
                if whose.starts_with("mending") { if let Some(p) = &mut s.play { p.in_use.sample_mending(whose == "mendingbusy"); } }
                else if let Some(p) = &mut s.play { p.waits = Some(in_use::Waiting::sample(serde_json::from_value(whose.into()).unwrap_or(in_use::Slot::Unknown), ended, now)); #[cfg(engine)] { p.video = None; } }
            } else if what == "taken" {
                s.taken = Some(in_use::Taken { title: "Foundation".into(), mine: whose == "mine", since: s.clock + 60.0, ..in_use::Taken::new(&serde_json::json!({ "name": "Jask’s PC", "who": who }), None, 0.0) });
            } else {
                s.play(Playing { title: "Dune: Part Two".into(), media_key: "movie|none|1".into(), ..Default::default() }, vec![]);
                let h = in_use::Holder { device: "d".into(), name: "Living room TV".into(), title: "Foundation".into(), detail: "S3 E5".into(), can_stop: true, who, mine: whose == "mine", art: Some("/tg9I5pOY4M9CKj8U0cxVBTsm5eh.jpg".into()), ..Default::default() };
                if let Some(p) = &mut s.play { p.error = Some(h.words()); p.in_use.sample(h); #[cfg(engine)] { p.video = None; } }
            }
        }
        // asking shows someone signing in elsewhere.
        if start == "asking" { s.prefs.welcomed = true; s.asks = vec![Ask { code: "ABCD2345".into(), name: "Chrome on Windows".into(), choices: vec!["482913".into(), "105577".into(), "930264".into()], until: net::wall_ms() as f64 + 600_000.0 }]; }
        // live:<page> opens Live TV on one of its pages ("sport", "tv", "guide", "channels", "choose", "picker", "month:<ahead>:<day>").
        // downloads opens their panel with made-up ones.
        if start == "downloads" { ui::downloads::sample(s); s.dl.made_up = true; }
        // recordings opens the Library's list, recordings:clash the clash card over a player, recordings:streams Settings' logins view.
        if start == "recordings" || start.starts_with("recordings:") { recordings::sample(s, start.strip_prefix("recordings:").unwrap_or("")); }
        // room, room:join and room:player draw Watch together with made-up people, asking core nothing.
        if start == "room" || start.starts_with("room:") { rooms::sample(s, &start); }
        // library, or settings:<page's place in the list>.
        if start == "library" { s.dest = Dest::Library; }
        // search:<words> has them typed.
        if let Some(words) = start.strip_prefix("search:") { s.query = TextEdit::new(words); }
        if let Some(n) = start.strip_prefix("settings:").and_then(|n| n.parse().ok()) { s.dest = Dest::Settings; s.settings_page = ui::settings::Page::nth(n); }
        if let Some(page) = start.strip_prefix("live:") { s.dest = Dest::Live; s.live.start_on(page); }
        let p: Vec<&str> = if start.starts_with("live:") || start.starts_with("settings:") { Vec::new() } else { start.split(':').collect() };
        if let (Some(what), Some(kind), Some(Ok(tmdb))) = (p.first(), p.get(1), p.get(2).map(|t| t.parse::<i64>())) {
            let show = *kind == "show";
            let card = Card { key: format!("{kind}:{tmdb}"), tmdb: Some(tmdb), show, ..Default::default() };
            let entry = s.title(card);
            s.open.push(entry);
            if *what == "sources" {
                let ep = p.get(3).zip(p.get(4)).and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
                s.show_sources(ep);
            }
        }
    }
    // Settings can open straight on a page (`JASKTV_START=settings:1`), which skips `select`'s loads.
    if s.dest == Dest::Settings && s.settings_page == Some(ui::settings::Page::Sources) { s.load_debrid(); }
    s.preload_cached_views();
    // The first screen is Home, which reads the library (watching/watchlist/owned) and
    // downloads — not either catalogue home or the separate owned list. Those load
    // lazily now: a home on `select()` to Movies/Shows (poll refreshes only the current
    // destination's stale/missing home), owned via the library's own list, a server
    // check that reports media pending, or the Library route. Firing all of them here
    // saturated core/network before Home could paint on Fire TV. A preloaded saved
    // home still paints instantly when its tab is visited, live refresh following.
    // `load_library` asks for downloads itself; asking again here fired a duplicate
    // /api/downloads at startup (§9.1 — the async preload leaves the library absent at
    // this point, so the old unconditional ask always doubled). Ask directly only
    // when the library was already present, keeping exactly one ask on every path.
    // `/api/library` already returns the watching rows (and the cached-view preload
    // seeds `watching` from it too), so the old fallback `/api/watching` request was
    // a duplicate when the library ask was in flight. Keeping only `load_library`
    // means a failed library ask is retried by poll before watching appears; the
    // tradeoff is that a working `/api/watching` no longer fills Continue Watching
    // while `/api/library` itself is failing.
    if s.library.is_none() { s.load_library(); } else { s.load_downloads(); }
    startup::mark("app.setup.done");
}

/// The state the window opens with: the last active profile's cached language, or this device's choice, is applied
/// before the first view builds any string.
fn startup_state(handle: AppHandle<State>, prefs: prefs::Prefs, prefs_note: Option<String>) -> State {
    crate::i18n::install(prefs.startup_language());
    let (anime_default, nsfw_default) = (prefs.anime_default, prefs.nsfw_default);
    first_state(handle, prefs, prefs_note, anime_default, nsfw_default)
}

/// The app as it opens: nothing loaded, on Home.
fn first_state(handle: AppHandle<State>, prefs: prefs::Prefs, prefs_note: Option<String>, anime_default: bool, nsfw_default: bool) -> State {
        State {
        asked: notices::asked(&prefs),
        #[cfg(any(windows, test))]
        telling: Default::default(),
        #[cfg(linked)]
        devices: Default::default(),
        handle,
        live: Default::default(),
        dest: Dest::Home,
        query: TextEdit::new(""),
        account: None, account_at: -10.0, account_sync_until: 0.0, syncing: Default::default(), syncing_open: false, syncing_at: -30.0, just_joined: false, syncing_asked: false,
        sign_in_note: None, sign_up_open: false, show_sign_in: false, pending_open_url: None,
        playlists: None, playlist_note: None, adding_playlist: false, phone_form: None, phone_form_tag: None, phone_form_gen: 0, phone_form_asked: None, phone_form_at: -10.0, playlists_at: 0.0, playlist_busy: false, playlist_added: None, setup: None, free: None, free_now: Default::default(), free_now_due: 0.0, pl_kind: 0,
        pl_name: TextEdit::new(""), pl_url: TextEdit::new(""), pl_user: TextEdit::new(""),
        pl_pass: TextEdit::new("").secure(), pl_mac: TextEdit::new(""),
        tmdb_key_edit: TextEdit::new("").secure(), tmdb_hint: None, pair_code_edit: TextEdit::new(""), approve_code_edit: TextEdit::new(""), room_code_edit: TextEdit::new(""), room_chat_edit: TextEdit::new(""), approve_pending: None, approve_scanned: None, title_pressed: None, page_retry: None, join_showing: None, join_poll_at: 0.0, scanning_qr: false, qr_for_server: false, qr_started_at: 0.0, qr_last_frame: 0.0, qr_camera_since: 0.0, qr_camera_try: 0.0, qr_preview: None, qr_preview_ver: 0,
        omdb_key_edit: TextEdit::new("").secure(), omdb_hint: None, server_health: None, discovered: Vec::new(),
        server_addr_edit: TextEdit::new(""), server_secret_edit: TextEdit::new("").secure(),
        addons: None, addon_edit: TextEdit::new(""), addon_note: None, addon_busy: false, ext: Default::default(),
        servers: None, server_kind: model::ServerKind::Jellyfin, server_address: TextEdit::new(""), server_user: TextEdit::new(""),
        server_password: TextEdit::new("").secure(), server_token: TextEdit::new("").secure(), server_pending: None,
        server_found: Vec::new(), server_note: None, server_busy: false, server_check_at: 0.0,
        integrations: None, integration_pending: None, integration_note: None, integration_busy: false, integration_poll_at: 0.0, integration_gen: 0,
        mdblist: None, mdblist_key_edit: TextEdit::new("").secure(), mdblist_hint: None, mdblist_busy: false, mdblist_note: None,
        account_note: None, found_service: found_subs::Service::new(), manage: Default::default(), settings_page: None, settings_form: None, settings_remove: None, settings_in_list: false, account_devices: None, account_devices_asked: 0, enrolled_cache: None, enrolled_dirty: BTreeSet::new(), subtitle_style_sent: None, enrolled_request: 0, enrolled_scope: 0, enrolled_inflight: false, enrolled_seed: true, prefs_note,
        searched: String::new(),
        search_due: None, search_waits: 0,
        search_generation: 0, search_whole: false, search_weights: held::Weights::new(),
        results: None, found: Found::default(), search_scope: 0, search_type: 0,
        homes: [None, None],
        library: None, downloads: vec![], title_lookups: TitleLookups::default(), listing_cache: RefCell::new(ListingCache::default()), listing_rev: 0, downloads_free: 0.0, downloads_at: 0.0,
        downloads_open: false, dl: Default::default(), rec: Default::default(), download_hist: Vec::new(), downloads_request: 0, focus_back: None,
        server_owned: None, owned_request: 0,
        watchlist_pending: false,
        personal_collection: None, personal_kind: 0, personal_sort: 0, personal_scroll: 0.0,
        resume_on_start: None,
        library_request: 0, home_requests: [0, 0], home_in_flight: [None, None], account_epoch: 0, account_request: 0,
        stale_homes: [false; 2],
        stale_library: false,
        cached_preload_gen: 0,
        watchlist_note: None,
        watching_note: None,
        imdb_scores: HashMap::new(),
        anime_pages: HashMap::new(),
        card_imdb_scores: HashMap::new(),
        card_scores_asked: HashSet::new(),
        anime_scores: HashMap::new(),
        anime_wanted: Vec::new(),
        anime_scores_asked: HashSet::new(),
        anime_asking: false,
        card_artwork: HashMap::new(),
        removing_watching: false,
        watching: vec![],
        server: ServerState::Checking, server_due: 0.0, server_request: 0, pc: None, pc_at: -10.0, account_open: false, profiles: vec![], profile_edit: None,
        matching: None,
        open: vec![],
        hover: None,
        keys: Default::default(),
        titles: Default::default(),
        hero: [0; 3],
        hero_at: 0.0,
        hero_visible: [false; 3],
        hover_row: None,
        probes: HashMap::new(),
        sources: None, sources_at: 0.0, sources_gen: 0, sources_target: None, slow_sources_asked: None, episodes_gen: 0, source_filter: 0, source_expanded: None, source_copies: None, source_note: None, player_sources: false, fallback_pending: false, fallback_for: None,
        show_sources: None, show_sources_open: false, show_sources_season: 0, show_sources_at: 0.0, show_sources_gen: 0, show_sources_target: None,
        show_season_sources: None, show_season_download_open: false, show_season_source: None, show_season_episodes: Vec::new(), show_season_sizes_loading: false, show_season_note: None, show_quick_note: None, show_season_gen: 0, show_season_target: None, show_season_sizes_gen: 0, show_season_sizes_target: None,
        player_episodes: false, player_title: None, player_episode_season: None,
        play: None,
        #[cfg(engine)]
        multiview: None,
        #[cfg(engine)]
        mv_chooser: false,
        #[cfg(engine)]
        mv_capacity: None,
        #[cfg(engine)]
        mv_holder: None,
        #[cfg(engine)]
        mv_holder_key: None,
        #[cfg(engine)]
        mv_holder_item: None,
        #[cfg(engine)]
        mv_holder_stopping: false,
        #[cfg(engine)]
        mv_take: None,
        #[cfg(engine)]
        mv_preview: None,
        #[cfg(engine)]
        mv_book: HashMap::new(),
        #[cfg(engine)]
        mv_lanes: HashMap::new(),
        #[cfg(engine)]
        mv_pending: Vec::new(),
        #[cfg(engine)]
        mv_seq: 0,
        #[cfg(engine)]
        mv_max: 0,
        #[cfg(engine)]
        mv_volume: 1.0,
        #[cfg(engine)]
        mv_bound: None,
        #[cfg(engine)]
        mv_play_lane: 0,
        images: Images::blank(),
        clock: 0.0, volume_saved_at: -1.0,
        waker: None,
        fullscreen: false,
        small: false,
        film_full: false,
        film_on: false,
        updates: Default::default(),
        mac_buttons: MacButtons { on: cfg!(target_os = "macos"), ..Default::default() },
        #[cfg(target_os = "macos")]
        window_full: false,
        sleep: None,
        lib_type: 0,
        sorts: [0; 7], genres: std::array::from_fn(|_| Vec::new()), anime: [anime_default; 7], nsfw: [nsfw_default; 7], unwatched: false, marking: false, page_scroll: [0.0; 8], prev_open_len: 0,
        scope: [0, 0],
        menu: None,
        art: None,
        accents: HashMap::new(),
        row_focus: HashMap::new(),
        row_left: None,
        last_card_row: None,
        skip_row_memory_once: None,
        nav_rows: RefCell::new(Vec::new()),
        nav_x: None,
        nav_pending: None,
        carousel_active: HashMap::new(),
        card_grow_focus: None,
        hero_lit: rune::Live::new(0.0),
        card_grow_hover: None,
        pin_entry: None, asks: Vec::new(), ask_note: None, taken: None, awake: false,
        parental_ok: false,
        last_focus_key: None, tv_dpad_at: None,
        tv_bar_opacity: rune::Live::new(1.0),
        desktop_header_opacity: rune::Live::new(1.0), desktop_header_title_opacity: rune::Live::new(1.0),
        live_tabs_opacity: rune::Live::new(1.0), live_tabs_glass: rune::Live::new(0.0), live_tabs_offset: rune::Live::new([0.0; 2]),
        page_scroll_y: 0.0, search_focus: false,
        tv_keys: false, tv_field_key: "search", tv_keyboard_shift: false, tv_keyboard_system: false,
        tv_focus_ctx: None, tv_context: None, tv_context_restore: None, play_focus_pending: false, tv_ok_down: None, tv_long_fired: false,
        tv_hold_ring: None, tv_hold_progress: rune::Live::new(0.0), tv_pointer_hold: None, tv_up_hold: TvUpHold::Idle, up_to_nav_pending: None, back_reveal_at: None, title_entry_at: None, title_entry_touched: false, tv_repeat_at: None, tv_repeat_steps: 0, tv_last_move: None,
        tv_synthetic_enter: false, tv_seek_repeat: 0,
        search_open: false, search_over: (Vec::new(), 0.0),
        waves_time: rune::Live::new(0.0),
        waves_visible: false,
        waves_opacity: rune::Live::new(0.0),
        waves_until: 0.0,
        waves_was_on_screen: false,
        waves_visible_armed_at: -1_000_000_000.0,
        waves_last: 0.0,
        waves_pixels: rune::Pixels::new(),
        waves_pixels_at: 0.0,
        waves_pixels_ink: [[f32::NAN; 4]; 4],
        waves_pixels_ready: false,
        inks: std::array::from_fn(|_| rune::Live::new([0.0, 0.0, 0.0, 1.0])),
        ink_target: [[0.0, 0.0, 0.0, 1.0]; 4],
        zoom: 1.0,
        fit_zoom: 1.0,
        prefs,
        #[cfg(all(target_arch = "wasm32", feature = "demo"))]
        scene: demo::scene(),
    }
}

/// The picture's strongest colour, as the desktop app finds it: hue buckets weighted by saturation² × brightness,
/// the winner's average, pushed to full brightness.
fn accent_of(bytes: &[u8]) -> Option<[f32; 3]> {
    let img = image::load_from_memory(bytes).ok()?.to_rgb8();
    let (w, h) = img.dimensions();
    let mut buckets = [[0f32; 4]; 18];
    let (sx, sy) = ((w / 32).max(1), (h / 32).max(1));
    for y in (0..h).step_by(sy as usize) {
        for x in (0..w).step_by(sx as usize) {
            let p = img.get_pixel(x, y).0;
            let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
            let (hue, sat, val) = hsv(r / 255.0, g / 255.0, b / 255.0);
            if val < 0.15 || sat < 0.12 { continue; }
            let wt = sat * sat * val;
            let k = &mut buckets[((hue * 18.0) as usize).min(17)];
            k[0] += wt; k[1] += wt * r; k[2] += wt * g; k[3] += wt * b;
        }
    }
    let best = buckets.iter().max_by(|a, b| a[0].total_cmp(&b[0]))?;
    if best[0] <= 0.4 { return Some([0x3A as f32 / 255.0, 0x5A as f32 / 255.0, 0x8C as f32 / 255.0]); }
    let (hue, sat, _) = hsv(best[1] / best[0] / 255.0, best[2] / best[0] / 255.0, best[3] / best[0] / 255.0);
    Some(rgb(hue, sat.clamp(0.55, 0.9), 1.0))
}

fn hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    let sector = if d == 0.0 { 0.0 } else if max == r { ((g - b) / d).rem_euclid(6.0) } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    let h = sector / 6.0;
    (h, if max == 0.0 { 0.0 } else { d / max }, max)
}

fn rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let i = (h.rem_euclid(1.0) * 6.0).floor();
    let f = h.rem_euclid(1.0) * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
    match i as i32 { 0 => [v, t, p], 1 => [q, v, p], 2 => [p, v, t], 3 => [p, q, v], 4 => [t, p, v], _ => [v, p, q] }
}

/// TV/arm32 waves tile size in texels (one 16:9 screenful, mirror-wrapped by the view).
const WAVES_TILE_W: u32 = 480;
const WAVES_TILE_H: u32 = 270;

/// Triangle wave in [-1, 1] for phase `v` (radians): fract/abs/clamp only, no trig —
/// the CPU stand-in for the shader's sine warp/field on a 130k-texel tile at 5 Hz.
fn waves_tri(v: f32) -> f32 {
    let p = v * 0.15915494_f32; // 1 / (2 pi)
    1.0 - 4.0 * (p - p.floor() - 0.5).abs()
}

/// One 480x270 straight-alpha sRGB RGBA tile of the dithered waves in the four `inks`
/// tones, at phase `time` seconds — the CPU mirror of the desktop `WAVES_WGSL` field
/// (same warp/field frequencies and 4-tone quantization, 4x4 Bayer instead of 8x8, and a
/// milder baked shade that stays continuous when the view mirror-wraps the tile).
/// Rows top first, alpha 255 throughout (the backdrop is opaque).
fn waves_tile_bytes(inks: &[[f32; 4]; 4], time: f32) -> Vec<u8> {
    const BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let (w, h) = (WAVES_TILE_W as usize, WAVES_TILE_H as usize);
    let mut rgba = vec![0u8; w * h * 4];
    let gain = 0.72f32;
    for y in 0..h {
        let py = y as f32 / h as f32;
        // Per-row tone bytes: the shader's gain and bottom shade, baked per row.
        let down = ((py - 0.25) / 0.75).clamp(0.0, 1.0);
        let shade = gain * (1.0 - 0.35 * (down * down * (3.0 - 2.0 * down)));
        let tones: [[u8; 3]; 4] = std::array::from_fn(|i| {
            [0, 1, 2].map(|c| (inks[i][c] * shade).clamp(0.0, 1.0).mul_add(255.0, 0.5) as u8)
        });
        let warp_x = 0.45 * waves_tri(py * 2.6 + time * 0.2);
        for x in 0..w {
            let px = x as f32 / h as f32;
            let qx = px * 2.2 + warp_x;
            let qy = py * 2.2 + 0.45 * waves_tri(px * 2.1 - time * 0.16);
            let dx = qx - 1.6;
            let dy = qy - 0.9;
            let field = waves_tri(qx * 1.9 + time * 0.12)
                + waves_tri(qy * 2.7 - time * 0.1)
                + waves_tri((qx + qy) * 1.3 + time * 0.07)
                + waves_tri((dx * dx + dy * dy).sqrt() * 3.1 - time * 0.17);
            let v = (field * 0.125 + 0.5).clamp(0.0, 1.0);
            let tone = ((v * 3.0) + f32::from(BAYER4[y & 3][x & 3]) / 16.0).floor().clamp(0.0, 3.0) as usize;
            let at = (y * w + x) * 4;
            rgba[at..at + 3].copy_from_slice(&tones[tone]);
            rgba[at + 3] = 255;
        }
    }
    rgba
}

/// The waves' four tones from the accent: near black up to a bright, slightly shifted version of it.
fn ink_tones(accent: [f32; 3]) -> [[f32; 4]; 4] {
    let (h, s, _) = hsv(accent[0], accent[1], accent[2]);
    let tone = |dh: f32, s: f32, v: f32| { let c = rgb((h * 360.0 + dh + 360.0) % 360.0 / 360.0, s.clamp(0.0, 1.0), v); [c[0], c[1], c[2], 1.0] };
    [tone(0.0, s, 0.03), tone(-6.0, s, 0.17), tone(4.0, s * 0.95, 0.36), tone(14.0, s * 0.7, 0.62)]
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// A recording plays through core's file route (which serves ranges and waits for a growing file), not `/api/direct`.
    #[test]
    fn a_recordings_media_key_opens_the_recordings_file_route() {
        assert!(play_address("rec|job-1", true, false).ends_with("/api/recordings/file/job-1"), "a recording's route");
        assert!(play_address("rec|a b", true, false).ends_with("/api/recordings/file/a%20b"), "ids are escaped in the address");
        assert!(play_address("movie|p|1", true, false).contains("/api/direct?k=movie%7Cp%7C1"), "other keys keep the direct route");
        assert!(!play_address("rec|job-1", false, false).contains("/api/direct"), "recordings never ask the provider's stream");
    }

    /// A Multiview pane asks beside its others on both routes, so core keeps the other panes' gate rows.
    #[test]
    fn a_multiview_panes_address_asks_beside_its_others() {
        assert!(play_address("movie|p|1", false, true).ends_with("/api/direct?k=movie%7Cp%7C1&ask=1&beside=1"));
        assert!(play_address("movie|p|1", true, true).ends_with("/api/direct?k=movie%7Cp%7C1&beside=1"));
        assert!(stream_address("movie|p|1", 12.5, true).ends_with("/api/stream?k=movie%7Cp%7C1&t=12.5&beside=1"));
        assert!(stream_address("movie|p|1", 12.5, false).ends_with("/api/stream?k=movie%7Cp%7C1&t=12.5"));
    }

    /// ExoPlayer that failed isn't loading: taken for open, a stream that isn't there was asked for four more times and the
    /// others never were.
    #[test]
    fn a_failure_is_not_an_opening() {
        assert!(has_opened(false, false) && !has_opened(false, true) && !has_opened(true, false));
        let found = ["This stream was not found (404)", "Server returned 404 Not Found", "HTTP 404: clip", "HTTP 404: gone", "HTTP 404: nothing"].map(core_found);
        assert_eq!(found, [Some("nothing"), Some("nothing"), Some("clip"), Some("gone"), Some("nothing")]);
        assert_eq!(core_found("5XX: 509"), None);
    }

    /// Only what a stream did by itself is held against it.
    #[test]
    fn a_busy_or_unreachable_provider_is_not_the_streams_fault() {
        for why in ["5XX: 509", "Server returned 5XX Server Error reply", "5XX: open timed out", "HTTP 429", "The stream timed out", "Couldn't reach the stream", "it stopped coming", "Connection refused"] { assert!(!its_own_doing(why), "{why}"); }
        for why in ["The provider refused this stream (403)", "Server returned 403 Forbidden (access denied)", "Playback failed (HTTP 410)", NEVER_PLAYED] { assert!(its_own_doing(why), "{why}"); }
    }

    /// Android's markers classify translated errors, then stay out of the words shown to people.
    #[test]
    fn translated_engine_markers_are_read_and_hidden() {
        assert!(timed_out("TIMEOUT: Délai d’attente du flux dépassé"));
        assert!(!timed_out("NET: Impossible de joindre le flux"));
        assert_eq!(plain_why("Couldn't play this (NET: Impossible de joindre le flux)"), "Couldn't play this (Impossible de joindre le flux)");
        assert_eq!(plain_why("DEVICE: Aucun décodeur pour ce flux sur cet appareil"), "Aucun décodeur pour ce flux sur cet appareil");
    }

    /// How long one row of the phone's Library takes to build while it scrolls, on this computer: run it alone with
    /// `JASKTV_PHONE=1 cargo test -p jasktv --lib library_row_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn library_row_cost() {
        assert!(ui::forced_phone(), "set JASKTV_PHONE=1");
        let app = App::new(AppSpec::without_init("t", (384.0, 832.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let card = |i: i64| Card {
            key: format!("movie-{i}"), title: format!("A Reasonably Long Film Title {i}"), year: Some(1990 + i % 35), rating: Some(6.0 + (i % 30) as f64 / 10.0),
            overview: Some("Two strangers meet on a train and spend a night walking around a city neither of them knows. ".repeat(3)),
            poster: Some(format!("/poster{i}.jpg")), backdrop: Some(format!("/backdrop{i}.jpg")), tmdb: Some(1000 + i), quality: 1080 + (i % 2) * 1080,
            genres: vec!["Drama".into(), "Comedy".into(), "Romance".into()], owned: true, network_logo: (i % 4 == 0).then(|| "/logo.png".into()), ..Default::default()
        };
        let cards: Vec<Card> = (0..600).map(card).collect();
        let one = cards[7].clone();
        // Every poster is there already: nothing is asked of the network, and a card shows a picture as it does in use.
        let pictures = ImageCache::new(std::sync::Arc::new(|| {}));
        for (i, card) in cards.iter().enumerate() {
            for url in [ui::card_image(card, false), card.network_logo.as_ref().map(|l| net::image(l, "w154"))].into_iter().flatten() {
                let image = pictures.rgba(8, 12, vec![(i * 7) as u8; 8 * 12 * 4]);
                s.images.slots.borrow_mut().insert(url, ImageSlot { image: Some(image), prev: None, used: 0, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 0 });
            }
        }
        s.library = Some(Library { owned: cards, ..Default::default() });
        s.dest = Dest::Library;
        let mut rt = rune::Runtime::new(s, ui::view, (384.0, 832.0), rune::Env::new(true, 3.75));
        for _ in 0..30 { rt.frame(1.0 / 120.0); }
        let nodes = |rt: &rune::Runtime<State>| rt.core().tree.iter_nodes().count();
        let page = {
            let core = rt.core();
            let v = core.commit.virtuals.keys().next().expect("a grid of rows on the page").clone();
            println!("grid {v}, {} elements on the page", nodes(&rt));
            let v = &core.commit.virtuals[&v];
            core.tree.id_of_path(v.scroll_path.as_str()).expect("its scroller")
        };
        let us = |t: rune::time::Instant| t.elapsed().as_secs_f64() * 1e6;
        let median = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); v[v.len() / 2] };
        let mut build = Vec::new();
        for i in 0..400 {
            let t = rune::time::Instant::now();
            std::hint::black_box(ui::poster_card(&rt.state, &one, 112.0, format!("k{i}"), None, false));
            build.push(us(t));
        }
        let mut copy = Vec::new();
        for _ in 0..400 { let t = rune::time::Instant::now(); std::hint::black_box(one.clone()); copy.push(us(t)); }
        let (mut with_row, mut scroll) = (Vec::new(), Vec::new());
        for _ in 0..900 {
            rt.core_mut().scroll.scrolls.get_mut(&page).unwrap().offset += 24.0;
            let (rows, t) = (rt.stats.commits, rune::time::Instant::now());
            rt.frame(1.0 / 120.0);
            if rt.stats.commits > rows { with_row.push(us(t)) } else { scroll.push(us(t)) }
        }
        println!("elements after scrolling {}", nodes(&rt));
        let st = &rt.stats;
        println!("why the whole page was laid out: lists {} sizing {} scroller {} style {} inside {} across {:?} check {}", st.remount_blocked_multi_or_items, st.remount_blocked_sizing_or_epoch, st.remount_blocked_scrollport,
            st.remount_blocked_boundary_style, st.remount_blocked_interior_hazard, st.remount_cross_boundary_reasons, st.remount_blocked_post_check);
        // The same rows built between frames, as the phone does it: the build, then the frame that paints it.
        let (mut ahead, mut paints, mut all, mut built) = (Vec::new(), Vec::new(), Vec::new(), false);
        for _ in 0..900 {
            rt.core_mut().scroll.scrolls.get_mut(&page).unwrap().offset -= 24.0;
            let t = rune::time::Instant::now();
            rt.frame(1.0 / 120.0);
            all.push(us(t));
            if std::mem::take(&mut built) { paints.push(us(t)); }
            let t = rune::time::Instant::now();
            if rt.build_ahead() { ahead.push(us(t)); built = true; }
        }
        if !ahead.is_empty() { println!("frame split: building ahead {:.0} us ({}), painting it {:.0} us", median(&mut ahead), ahead.len(), median(&mut paints)); }
        println!("TOTAL for 900 frames: in frames {:.0} ms, between frames {:.0} ms, together {:.0} ms", all.iter().sum::<f64>() / 1e3, ahead.iter().sum::<f64>() / 1e3, (all.iter().sum::<f64>() + ahead.iter().sum::<f64>()) / 1e3);
        all.sort_by(f64::total_cmp);
        println!("frame of any kind: typical {:.0} us, 1 in 10 over {:.0}, 1 in 20 over {:.0}, 1 in 50 over {:.0}, worst {:.0}; over 1 ms {}", all[450], all[810], all[855], all[882], all[899], all.iter().filter(|x| **x > 1000.0).count());
        println!("copying a card {:.1} us, building one {:.1} us (a row has 3)", median(&mut copy), median(&mut build));
        println!("frame that adds a row {:.0} us ({} of them), frame that only scrolls {:.0} us ({})", median(&mut with_row), with_row.len(), median(&mut scroll), scroll.len());
    }

    /// Both scores show whole under a card too narrow for them: the text is as wide there as with room to spare.
    #[test]
    fn scores_under_a_narrow_card_are_not_cut() {
        fn width(card: f32) -> f32 {
            let mut rt = rune::Runtime::new(card, |card: &f32, _: &mut rune::Cx<f32>| {
                let scores = [("TMDB", "8.6".to_string(), rune::Color::WHITE), ("IMDb", "9.0".to_string(), rune::Color::WHITE)];
                rune::el().child(rune::col().w(*card).child(ui::card_ratings(&scores)))
            }, (600.0, 100.0), rune::Env::new(true, 1.0));
            rt.frame(0.0);
            rt.instances.iter().map(|i| i.rect[0] + i.rect[2]).fold(0.0, f32::max)
        }
        let whole = width(400.0);
        assert!(whole > 60.0, "the scores drew ({whole})");
        assert!((width(60.0) - whole).abs() < 0.5, "cut at {} of {whole}", width(60.0));
    }

    /// Cards are kept between rebuilds (`ui::remembered_card`). Every rebuild here also builds each kept card afresh and
    /// panics if the two differ, while one thing a card shows changes at a time.
    #[test]
    fn a_remembered_card_shows_every_change() {
        remembered_cards_show_every_change(false);
        remembered_cards_show_every_change(true);
    }

    fn remembered_cards_show_every_change(shelves: bool) {
        let app = App::new(AppSpec::without_init("t", (384.0, 832.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let cards: Vec<Card> = (0..90).map(|i| Card { key: format!("movie-{i}"), title: format!("Film {i}"), year: Some(2000), rating: Some(7.0), quality: 1080, poster: Some(format!("/p{i}.jpg")), network_logo: Some("/n.png".into()), tmdb: Some(i), owned: true, ..Default::default() }).collect();
        let pictures = ImageCache::new(std::sync::Arc::new(|| {}));
        let slot = |image: Option<Image>| ImageSlot { image, prev: None, used: 0, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 0 };
        for card in &cards { s.images.slots.borrow_mut().insert(ui::card_image(card, false).unwrap(), slot(None)); }
        let logo = net::image("/n.png", "w154");
        s.images.slots.borrow_mut().insert(logo.clone(), slot(None));
        let poster = ui::card_image(&cards[0], false).unwrap();
        s.library = Some(Library { owned: cards, ..Default::default() });
        s.dest = Dest::Library;
        if shelves {
            let owned = s.library.as_ref().unwrap().owned.clone();
            let shelf = |n: usize| Shelf { id: format!("s{n}"), title: format!("Shelf {n}"), style: if n == 1 { "wide" } else { "" }.into(), items: owned[n * 20..n * 20 + 20].to_vec().into() };
            s.homes[0] = Some(Home { shelves: (0..3).map(shelf).collect(), catalogue_ready: true, ..Default::default() });
            s.dest = Dest::Movies;
        }
        let mut rt = rune::Runtime::new(s, ui::view, (384.0, 832.0), rune::Env::new(true, 2.0));
        rt.verify_memos(rune::memo::MemoVerifyMode::Strict { every: 1 });
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        let key = if shelves { "s0-0" } else { "mine-0-movie-0" }.to_string();
        assert!(rt.core().tree.iter_nodes().any(|n| n.key.as_deref() == Some(key.as_str())), "the first card");
        let art = |n: u8| { let i = pictures.rgba(8, 12, vec![n; 8 * 12 * 4]); i.wait().unwrap(); i };
        let (first, second, mark) = (art(1), art(2), art(3));
        let title = (false, 0i64);
        fn edit(s: &mut State, f: impl Fn(&mut Card)) {
            f(&mut s.library.as_mut().unwrap().owned[0]);
            if let Some(home) = s.homes[0].as_mut() {
                let mut items = home.shelves[0].items.to_vec();
                f(&mut items[0]);
                home.shelves[0].items = items.into();
            }
            s.bump_listing_rev();
        }
        let changes: Vec<(&str, Box<dyn FnOnce(&mut State)>)> = vec![
            ("poster arrives", { let (u, i) = (poster.clone(), first.clone()); Box::new(move |s| { s.images.slots.borrow_mut().get_mut(&u).unwrap().image = Some(i); }) }),
            ("poster replaced", { let (u, i) = (poster.clone(), second); Box::new(move |s| { s.images.slots.borrow_mut().get_mut(&u).unwrap().image = Some(i); }) }),
            ("network logo arrives", Box::new(move |s| { s.images.slots.borrow_mut().get_mut(&logo).unwrap().image = Some(mark); })),
            ("score", Box::new(move |s| { s.card_imdb_scores.insert(title, Some("8.1".into())); })),
            ("anime score", Box::new(move |s| { s.anime_scores.insert(title, Some(87)); })),
            ("downloading", Box::new(move |s| { s.title_lookups.downloading_titles.insert(title); })),
            ("downloaded", Box::new(move |s| { s.title_lookups.downloading_titles.clear(); s.title_lookups.downloaded_titles.insert(title); s.title_lookups.any_done = true; })),
            ("watchlisted", Box::new(move |s| { s.title_lookups.watchlist.insert(title); })),
            ("watchlist saving", Box::new(|s| s.watchlist_pending = true)),
            ("focused", { let k = key.clone(); Box::new(move |s| s.card_grow_focus = Some(k)) }),
            ("hovered", { let k = key.clone(); Box::new(move |s| { s.card_grow_focus = None; s.card_grow_hover = Some(k); }) }),
            ("titles off", Box::new(|s| s.prefs.show_card_titles = Some(false))),
            ("titles on", Box::new(|s| s.prefs.show_card_titles = Some(true))),
            ("renamed", Box::new(|s| { edit(s, |c| c.title = "Another name".into()); })),
            ("other quality", Box::new(|s| { edit(s, |c| c.quality = 2160); })),
        ];
        for (what, change) in changes {
            let (hits, misses) = rt.core().commit.memo_counts();
            rt.update(|s, _| change(s));
            for _ in 0..3 { rt.frame(1.0 / 60.0); }
            assert!(rt.stale_memo_reuses().is_empty(), "{what}: {:?}", rt.stale_memo_reuses());
            let now = rt.core().commit.memo_counts();
            assert!(now.1 > misses, "{what}: the card it changes is built again");
            println!("shelves {shelves}, {what}: built {} kept {}", now.1 - misses, now.0 - hits);
        }
        let (_, misses) = rt.core().commit.memo_counts();
        rt.update(|_, _| {});
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.core().commit.memo_counts().1, misses, "nothing changed: no card is built");
    }

    /// What one rebuild of a page on which nothing changed costs, stage by stage. `cargo test --release rebuild_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement, not a check"]
    fn rebuild_cost() {
        let app = App::new(AppSpec::without_init("t", (384.0, 832.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let cards: Vec<Card> = (0..600).map(|i| Card { key: format!("movie-{i}"), title: format!("A Reasonably Long Film Title {i}"), year: Some(2000), rating: Some(7.1), quality: 1080, poster: Some(format!("/p{i}.jpg")), tmdb: Some(i), owned: true, ..Default::default() }).collect();
        let pictures = ImageCache::new(std::sync::Arc::new(|| {}));
        for (i, card) in cards.iter().enumerate() {
            let image = pictures.rgba(8, 12, vec![(i * 7) as u8; 8 * 12 * 4]);
            s.images.slots.borrow_mut().insert(ui::card_image(card, false).unwrap(), ImageSlot { image: Some(image), prev: None, used: 0, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 0 });
        }
        s.library = Some(Library { owned: cards, ..Default::default() });
        s.dest = Dest::Library;
        if std::env::var("PAGE").is_ok_and(|p| p == "movies") {
            let owned = s.library.as_ref().unwrap().owned.clone();
            let shelf = |n: usize| Shelf { id: format!("s{n}"), title: format!("Shelf {n}"), style: if n % 3 == 1 { "wide" } else { "" }.into(), items: owned[n * 20..n * 20 + 20].to_vec().into() };
            s.homes[0] = Some(Home { featured: owned[..6].to_vec(), shelves: (0..12).map(shelf).collect(), catalogue_ready: true, ..Default::default() });
            s.dest = Dest::Movies;
        }
        let mut rt = rune::Runtime::new(s, ui::view, (384.0, 832.0), rune::Env::new(true, 3.75));
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        let (mut whole, mut n) = (Vec::new(), 0u64);
        let rounds = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(600);
        for _ in 0..rounds {
            rt.update(|_, _| {});
            let t = rune::time::Instant::now();
            rt.frame(1.0 / 60.0);
            whole.push(t.elapsed().as_secs_f64() * 1e6);
            n += 1;
        }
        let median = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); v[v.len() / 2] };
        println!("REBUILD {} elements, {n} rebuilds: whole frame {:.0} us, {:?}", rt.core().tree.iter_nodes().count(), median(&mut whole), rt.core().cache_counts());
    }

    /// What a frame costs while a shelf on the TV's Movies page slides sideways: run it alone with
    /// `JASKTV_TV=1 cargo test --release shelf_slide_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn shelf_slide_cost() {
        assert!(ui::on_tv(), "set JASKTV_TV=1");
        let app = App::new(AppSpec::without_init("t", (960.0, 540.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let cards: Vec<Card> = (0..240).map(|i| Card { key: format!("movie-{i}"), title: format!("A Reasonably Long Film Title {i}"), year: Some(2000), rating: Some(7.1), quality: 1080, poster: Some(format!("/p{i}.jpg")), tmdb: Some(i), owned: true, ..Default::default() }).collect();
        let pictures = ImageCache::new(std::sync::Arc::new(|| {}));
        for (i, card) in cards.iter().enumerate() {
            let image = pictures.rgba(8, 12, vec![(i * 7) as u8; 8 * 12 * 4]);
            s.images.slots.borrow_mut().insert(ui::card_image(card, false).unwrap(), ImageSlot { image: Some(image), prev: None, used: 0, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 0 });
        }
        let shelf = |n: usize| Shelf { id: format!("s{n}"), title: format!("Shelf {n}"), style: "".into(), items: cards[n * 20..n * 20 + 20].to_vec().into() };
        let featured = if std::env::var_os("HERO").is_some() { cards[200..205].to_vec() } else { Vec::new() };
        if !featured.is_empty() {
            let watchlist: Vec<Card> = cards[220..226].to_vec();
            s.library = Some(Library { watchlist: watchlist.clone(), owned: watchlist, ..Default::default() });
        }
        s.homes[0] = Some(Home { featured, shelves: (0..8).map(shelf).collect(), catalogue_ready: true, ..Default::default() });
        s.dest = Dest::Movies;
        let mut rt = rune::Runtime::new(s, ui::view, (960.0, 540.0), rune::Env::new(true, 2.0));
        // As `start` installs them: Up and Down between rows are the app's own (`grid_arrow`).
        rt.hooks.on_key_capture = Some(on_key);
        rt.hooks.on_key_up_capture = Some(on_key_up);
        for _ in 0..90 { rt.frame(1.0 / 60.0); }
        let strips: Vec<_> = rt.core().scroll.scrolls.iter().map(|(id, sc)| (*id, format!("{:?}", sc.offset))).collect();
        println!("scrollers {strips:?} instances {}", rt.instances.len());
        for (n, i) in rt.instances.iter().enumerate() {
            let area = i.rect[2].min(1920.0) * i.rect[3].min(1080.0) / 20736.0;
            // What the fast box program can't draw (`runs::is_fast_rect`): superellipse corners, slant or a border per side, a soft or rounded clip.
            let general = i.params[1].to_bits() & 0xF == 0 && (i.fade != [0; 4] || i.radii.iter().any(|r| *r < 0.0) || (i.uv != [0.0; 4] && i.uv[2] >= 0.0));
            if general { println!("GENERAL {n} {:?} {area:.2}% rect {:?} radii {:?} fill {:?} fade {:?} clip {:?}", i.kind(), i.rect, i.radii, i.fill, i.fade, i.clip); }
            if area > 1.0 { println!("BIG {n} {:?} {area:.1}% rect {:?} radii {:?} fill {:?} border {:?} params {:?} clip {:?}", i.kind(), i.rect, i.radii, i.fill, i.border, i.params, i.clip); }
        }
        let median = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); v[v.len() / 2] };
        #[inline(never)]
        fn sampled_frame(rt: &mut rune::Runtime<State>) { rt.frame(1.0 / 60.0); }
        for _ in 0..std::env::var("LOOPS").ok().and_then(|v| v.parse().ok()).unwrap_or(0) {
            for n in 0..20 {
                rt.key(KeyEvent { key: if n < 10 { rune::Key::Right } else { rune::Key::Left }, mods: Default::default() });
                for _ in 0..18 { sampled_frame(&mut rt); }
            }
        }
        for (what, key, presses) in [("down", rune::Key::Down, 5), ("right", rune::Key::Right, 10), ("up", rune::Key::Up, 4)] {
            let (mut plain, mut built, mut hits, mut misses) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            let mut after: Vec<Vec<f64>> = vec![Vec::new(); 18];
            for _ in 0..presses {
                rt.key(KeyEvent { key: key.clone(), mods: Default::default() });
                rt.key_up(KeyEvent { key: key.clone(), mods: Default::default() });
                std::thread::sleep(std::time::Duration::from_millis(90)); // `tv_arrow_gate` goes by the wall clock
                for after in &mut after {
                    let views = rt.core().commit.view_commits();
                    let t = rune::time::Instant::now();
                    rt.frame(1.0 / 60.0);
                    let us = t.elapsed().as_secs_f64() * 1e6;
                    let c = rt.core().cache_counts();
                    after.push(us);
                    if std::env::var_os("GLIDE").is_some() {
                        let focus = rt.core().focused_key().unwrap_or_default();
                        let mut at: Vec<_> = rt.core().scroll.scrolls.iter().filter_map(|(id, sc)| {
                            let i = rt.core().tree.slot_of_id(*id)?;
                            let key = rt.core().tree.node(i).key.as_deref().map(|k| format!("{k}")).unwrap_or_default();
                            (sc.offset != 0.0 || sc.x.offset != 0.0).then(|| format!("{key}:{:.0},{:.0}", sc.x.offset, sc.offset))
                        }).collect();
                        at.sort();
                        println!("GLIDE {what} {focus} {}", at.join(" "));
                        println!("COST {what} {us:.0} kept {} redone {} built {}", c.paint_hits, c.paint_misses, rt.core().commit.view_commits() != views);
                    }
                    if std::env::var_os("PLACES").is_some() {
                        // Where every shape on screen is drawn, in 1/64 px.
                        let nodes = rt.core().paint.spatial.nodes();
                        let q = |v: f32| (v * 64.0).round() as i64;
                        let mut places: Vec<_> = rt.instances.iter().filter_map(|i| {
                            let at = nodes.get(usize::from(i.spatial_id())).map_or([0.0; 2], |n| n.offset);
                            let r = [i.rect[0] + at[0], i.rect[1] + at[1], i.rect[2], i.rect[3]];
                            (r[0] < 1920.0 && r[1] < 1080.0 && r[0] + r[2] > 0.0 && r[1] + r[3] > 0.0).then(|| (r.map(q), i.fill.map(q), i.uv.map(q)))
                        }).collect();
                        places.sort();
                        println!("PLACES {what} {places:?}");
                    }
                    if rt.core().commit.view_commits() == views { plain.push(us); hits.push(f64::from(c.paint_hits as u32)); misses.push(f64::from(c.paint_misses as u32)); } else { built.push(us); }
                }
            }
            println!("KEYS {what}, by frame after the press: {}", after.iter_mut().map(|v| format!("{:.0}", median(v))).collect::<Vec<_>>().join(" "));
            println!("KEYS {what}: moving frame {:.0} us ({}), painted pieces kept {:.0} redone {:.0} (most {:.0}); rebuilding frame {:.0} us ({}); focus {:?}", median(&mut plain), plain.len(), median(&mut hits), median(&mut misses), misses.last().unwrap(), if built.is_empty() { 0.0 } else { median(&mut built) }, built.len(), rt.core().focused_key());
        }
    }

    /// Holds an arrow for `secs` as a remote does (a repeat every 50 ms, frames at 60 a second by the clock) and says what
    /// its frames cost.
    pub(crate) fn held(rt: &mut rune::Runtime<State>, what: &str, key: rune::Key, secs: f64) {
        let ev = || KeyEvent { key: key.clone(), mods: Default::default() };
        let (from, views) = (rt.core().focused_key().unwrap_or_default().to_string(), rt.core().commit.view_commits());
        let (start, mut next, mut cost) = (std::time::Instant::now(), 0.4, Vec::new());
        rt.key(ev());
        while start.elapsed().as_secs_f64() < secs {
            let t = std::time::Instant::now();
            if start.elapsed().as_secs_f64() >= next { rt.repeat_key(ev()); next += 0.05; }
            rt.frame(1.0 / 60.0);
            cost.push(t.elapsed().as_secs_f64() * 1e3);
            std::thread::sleep(std::time::Duration::from_secs_f64(1.0 / 60.0).saturating_sub(t.elapsed()));
        }
        rt.key_up(ev());
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        cost.sort_by(f64::total_cmp);
        println!("HELD {what}: frame {:.2} ms, one in twenty over {:.2}, worst {:.2}; built {} times in {} frames; {from} -> {}", cost[cost.len() / 2], cost[cost.len() * 19 / 20], cost[cost.len() - 1],
            rt.core().commit.view_commits() - views, cost.len(), rt.core().focused_key().unwrap_or_default());
    }

    /// What a show's page costs on a TV, in `view` and in the whole frame: the press, its files, TMDB's details, and moving
    /// about it. For three shows: 24 episodes, 400 in twenty seasons, and 400 in one. Run it alone with
    /// `JASKTV_TV=1 cargo test --release title_page_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn title_page_cost() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static VIEW: AtomicU64 = AtomicU64::new(0);
        fn view(s: &State, cx: &mut rune::Cx<State>) -> rune::El {
            let t = rune::time::Instant::now();
            let e = ui::view(s, cx);
            VIEW.fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
            e
        }
        assert!(ui::on_tv(), "set JASKTV_TV=1");
        let pictures = ImageCache::new(std::sync::Arc::new(|| {}));
        for (seasons, each) in [(2, 12), (20, 20), (1, 400)] {
            println!("\nSHOW of {seasons} seasons of {each}");
            let app = App::new(AppSpec::without_init("t", (960.0, 540.0), ui::view));
            let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
            s.library = Some(Library::default());
            let known = |s: &State, url: String| {
                let image = pictures.rgba(8, 12, vec![(url.len() * 7) as u8; 8 * 12 * 4]);
                s.images.slots.borrow_mut().insert(url, ImageSlot { image: Some(image), prev: None, used: 0, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 0 });
            };
            let card = Card { key: "show:7".into(), title: "A Show".into(), tmdb: Some(7), show: true, year: Some(2001), overview: Some("Something happens to someone. ".repeat(8)), poster: Some("/p.jpg".into()), backdrop: Some("/b.jpg".into()), ..Default::default() };
            let episodes: Vec<model::Episode> = (1..=seasons).flat_map(|n| (1..=each).map(move |e| model::Episode { season: n, episode: e, label: format!("S{n} E{e}"), name: Some(format!("What happened on day {e}")), overview: Some("They go somewhere, and it isn't what they thought. ".repeat(3)),
                still: Some(format!("/s{n}-{e}.jpg")), media_key: format!("ep|p|9/{n}-{e}"), url: format!("http://p.example/series/u/p/{n}{e}.mkv"), ..Default::default() })).collect();
            for e in &episodes { known(&s, net::image(e.still.as_deref().unwrap(), "w300")); }
            for (u, size) in [("/p.jpg", "w185"), ("/p.jpg", "w342"), ("/b.jpg", "w1280")] { known(&s, net::image(u, size)); }
            known(&s, ui::hero_url("/b.jpg", 960.0, false));
            let cast: Vec<Person> = (0..20).map(|n| Person { id: n, name: format!("An Actor {n}"), role: Some("Somebody".into()), photo: Some(format!("/a{n}.jpg")) }).collect();
            let recommendations: Vec<TitleRef> = (0..20).map(|n| TitleRef { tmdb: 100 + n, title: format!("Another Show {n}"), year: Some(2010), poster: Some(format!("/r{n}.jpg")), rating: Some(7.0), ..Default::default() }).collect();
            for n in 0..20 { known(&s, net::image(&format!("/a{n}.jpg"), "w185")); known(&s, net::image(&format!("/r{n}.jpg"), "w342")); }
            let details = Details { tagline: Some("It happens.".into()), runtime: Some(50), seasons: Some(seasons), status: Some("Ended".into()), genres: vec!["Drama".into()], tmdb_score: Some(8.0), cast, recommendations, ..Default::default() };
            let mut rt = rune::Runtime::new(s, view, (960.0, 540.0), rune::Env::new(true, 2.0));
            rt.hooks.on_key_capture = Some(on_key);
            rt.hooks.on_key_up_capture = Some(on_key_up);
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            let timed = |rt: &mut rune::Runtime<State>| {
                VIEW.store(0, Ordering::Relaxed);
                let t = rune::time::Instant::now();
                rt.frame(1.0 / 60.0);
                (t.elapsed().as_secs_f64() * 1e6, VIEW.load(Ordering::Relaxed) as f64 / 1e3)
            };
            let median = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); if v.is_empty() { 0.0 } else { v[v.len() / 2] } };
            let page = TitlePage { card: card.clone(), episodes, ..Default::default() };
            let steps: [(&str, Box<dyn Fn(&mut rune::Runtime<State>)>); 3] = [
                ("the press", { let card = card.clone(); Box::new(move |rt| rt.update(|s, tx| { s.open.clear(); s.titles.clear(); s.open_card(card.clone(), tx); })) }),
                ("its files", { let page = page.clone(); Box::new(move |rt| rt.update(|s, _| s.open[0].page = Some(TitlePage { coming: vec!["details".into()], ..page.clone() }))) }),
                ("the details", Box::new(move |rt| rt.update(|s, _| s.open[0].page = Some(TitlePage { details: Some(details.clone()), ..page.clone() })))),
            ];
            let mut got = vec![(Vec::new(), Vec::new()); 3];
            for _ in 0..9 {
                for ((_, step), got) in steps.iter().zip(&mut got) {
                    step(&mut rt);
                    let (whole, view) = timed(&mut rt);
                    got.0.push(whole);
                    got.1.push(view);
                    for _ in 0..12 { rt.frame(1.0 / 60.0); }
                }
            }
            for ((what, _), (whole, view)) in steps.iter().zip(&mut got) { println!("OPEN {what}: first frame {:.0} us, view {:.0}", median(whole), median(view)); }
            for _ in 0..90 { rt.frame(1.0 / 60.0); }
            let (mut whole, mut views) = (Vec::new(), Vec::new());
            for _ in 0..30 { rt.update(|_, _| {}); let (a, b) = timed(&mut rt); whole.push(a); views.push(b); }
            println!("REBUILD unchanged: {:.0} us, view {:.0}; {} elements, {} shapes", median(&mut whole), median(&mut views), rt.core().tree.iter_nodes().count(), rt.instances.len());
            rt.update(|_, tx| tx.focus_when_shown("play", true));
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            for (what, key, presses) in [("along the buttons", rune::Key::Right, 2), ("back along them", rune::Key::Left, 2), ("down into the seasons", rune::Key::Down, 1)] {
                moves(&mut rt, what, key, presses, &timed);
            }
            rt.update(|_, tx| { tx.scroll_to_y("page", 0.0); tx.focus_when_shown("ep-play-1-1", true) });
            for _ in 0..60 { rt.frame(1.0 / 60.0); }
            held(&mut rt, "down the episodes", rune::Key::Down, 3.0);
            rt.update(|_, tx| { tx.scroll_to_y("page", 0.0); tx.focus_when_shown("ep-play-1-1", true) });
            for _ in 0..60 { rt.frame(1.0 / 60.0); }
            for (what, stop, key) in [("down the episodes", "ep-play-1-1", rune::Key::Down), ("up the episodes", "ep-play-1-10", rune::Key::Up), ("along the cast", "cast-0", rune::Key::Right), ("along More like this", "rec-0", rune::Key::Right)] {
                rt.update(move |_, tx| tx.focus_when_shown(stop, true));
                for _ in 0..60 { rt.frame(1.0 / 60.0); }
                moves(&mut rt, what, key, 8, &timed);
            }
        }
        fn moves(rt: &mut rune::Runtime<State>, what: &str, key: rune::Key, presses: usize, timed: &dyn Fn(&mut rune::Runtime<State>) -> (f64, f64)) {
            let (mut first, mut rest, mut press, mut built, mut path) = (Vec::new(), Vec::new(), Vec::new(), 0, Vec::new());
            for _ in 0..presses {
                std::thread::sleep(std::time::Duration::from_millis(90)); // `tv_arrow_gate` goes by the wall clock
                let views = rt.core().commit.view_commits();
                let t = rune::time::Instant::now();
                rt.key(KeyEvent { key: key.clone(), mods: Default::default() });
                press.push(t.elapsed().as_secs_f64() * 1e6);
                rt.key_up(KeyEvent { key: key.clone(), mods: Default::default() });
                for n in 0..18 { let (us, _) = timed(rt); if n == 0 { first.push(us) } else { rest.push(us) } }
                built += rt.core().commit.view_commits() - views;
                path.push(rt.core().focused_key().unwrap_or_default().to_string());
            }
            let most = rest.iter().copied().fold(0.0, f64::max);
            let median = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); v[v.len() / 2] };
            println!("MOVE {what}: handling {:.0} us, first frame {:.0}, the rest {:.0} (most {most:.0}), built {built} times in {presses}; {}", median(&mut press), median(&mut first), median(&mut rest), path.join(" "));
        }
    }

    /// What opening on Home costs with a large library: the saved Library read and parsed off the UI's thread, then taken in
    /// and drawn, and the live one after it. `JASKTV_LIBRARY=<core's folder> cargo test --release home_start_cost -- --ignored
    /// --nocapture`, its `answers/` holding `library.json` and `owned.json`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn home_start_cost() {
        let ms = |t: rune::time::Instant| t.elapsed().as_secs_f64() * 1e3;
        let dir = std::path::PathBuf::from(std::env::var("JASKTV_LIBRARY").unwrap());
        let key = jasktv_core::view_key(&["library"], &[("maxHeight", "1080"), ("language", "en")]);
        let answer = |n: &str| std::fs::read(dir.join("answers").join(n)).unwrap();
        let size = if ui::desktop_layout() { (1440.0, 900.0) } else { (960.0, 540.0) };
        for round in ["first", "again"] {
            let t = rune::time::Instant::now();
            let text = jasktv_core::cached_view(&dir, &key).expect("a saved Library");
            let read = ms(t);
            let t = rune::time::Instant::now();
            let lib: Library = serde_json::from_str(&text).unwrap();
            println!("START {round}: {} titles, {:.1} MB saved, read in {read:.1} ms and parsed in {:.1}, off the UI's thread", lib.owned.len(), text.len() as f64 / 1e6, ms(t));
            let app = App::new(AppSpec::without_init("t", size, ui::view));
            let s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
            let mut rt = rune::Runtime::new(s, ui::view, size, rune::Env::new(true, 2.0));
            let t = rune::time::Instant::now();
            rt.frame(1.0 / 60.0);
            println!("START {round}: Home with nothing in {:.1} ms", ms(t));
            let mut step = |what: &str, f: Box<dyn FnOnce(&mut State)>| {
                let f = std::cell::Cell::new(Some(f));
                let t = rune::time::Instant::now();
                rt.update(|s, _| f.take().unwrap()(s));
                let taken = ms(t);
                let t = rune::time::Instant::now();
                rt.frame(1.0 / 60.0);
                let first = ms(t);
                for _ in 0..30 { rt.frame(1.0 / 60.0); }
                println!("START {round}: {what}: taken in in {taken:.2} ms, drawn in {first:.2}; {} elements", rt.core().tree.iter_nodes().count());
            };
            step("the saved Library", Box::new(move |s| s.library_came(lib)));
            step("nothing", Box::new(|_| {}));
            let lib: Library = serde_json::from_slice(&answer("library.json")).unwrap();
            step("the live Library", Box::new(move |s| s.library_came(lib)));
            let own: Vec<Card> = serde_json::from_slice(&answer("owned.json")).unwrap();
            let again = own.clone();
            step("what is owned", Box::new(move |s| s.owned_came(own)));
            step("what is owned, again", Box::new(move |s| s.owned_came(again)));
            step("nothing", Box::new(|_| {}));
            if !ui::on_tv() { continue; }
            rt.hooks.on_key_capture = Some(on_key);
            rt.hooks.on_key_up_capture = Some(on_key_up);
            rt.update(|_, tx| tx.focus_when_shown("nav-0", true));
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            held(&mut rt, "down Home", rune::Key::Down, 1.5);
            let first = format!("saved-{}-0", rt.state.library.as_ref().unwrap().watchlist[0].key);
            rt.update(|_, tx| tx.focus_when_shown(first, true));
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            held(&mut rt, "along the watchlist", rune::Key::Right, 4.0);
            held(&mut rt, "back along it", rune::Key::Left, 2.0);
        }
    }

    /// What each of the Library's filters and sorts costs on a TV with 5,000 titles, the first time and again. Run it as
    /// `title_page_cost`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn library_filter_cost() {
        assert!(ui::on_tv(), "set JASKTV_TV=1");
        let app = App::new(AppSpec::without_init("t", (960.0, 540.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let genres = ["Drama", "Comedy", "Animation", "Crime", "Horror", "Family"];
        let cards: Vec<Card> = (0..5000i64).map(|i| Card { key: format!("t:{i}"), title: format!("Title {}", i * 7919 % 5000), tmdb: Some(i), show: i % 3 == 0, year: Some(1950 + i % 75), rating: Some((i % 100) as f64 / 10.0), overview: Some("Something happens to someone. ".repeat(6)),
            poster: Some(format!("/p{i}.jpg")), genres: vec![genres[i as usize % 6].into(), genres[i as usize / 7 % 6].into()], original_language: Some(if i % 5 == 0 { "ja" } else { "en" }.into()), nsfw: i % 50 == 0, added: i, owned: true, ..Default::default() }).collect();
        s.library = Some(Library { owned: cards, ..Default::default() });
        s.dest = Dest::Library;
        let mut rt = rune::Runtime::new(s, ui::view, (960.0, 540.0), rune::Env::new(true, 2.0));
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        let steps: [(&str, fn(&mut State)); 10] = [("nothing", |_| {}), ("movies", |s| s.lib_type = 1), ("shows", |s| s.lib_type = 2), ("all", |s| s.lib_type = 0), ("A-Z", |s| s.sorts[6] = 1), ("newest", |s| s.sorts[6] = 2),
            ("top rated", |s| s.sorts[6] = 3), ("a genre", |s| s.genres[6] = vec!["Drama".into()]), ("no anime", |s| s.anime[6] = !s.anime[6]), ("nsfw", |s| s.nsfw[6] = !s.nsfw[6])];
        for round in ["first", "again"] {
            for (what, step) in &steps {
                rt.update(|s, _| step(s));
                let t = rune::time::Instant::now();
                rt.frame(1.0 / 60.0);
                let first = t.elapsed().as_secs_f64() * 1e6;
                for _ in 0..30 { rt.frame(1.0 / 60.0); }
                println!("LIB {round} {what}: {first:.0} us, {} titles, {} elements", rt.state.library_listing().1.len(), rt.core().tree.iter_nodes().count());
            }
            rt.update(|s, _| { s.genres[6].clear(); s.anime[6] = !s.anime[6]; s.nsfw[6] = !s.nsfw[6]; s.sorts[6] = 0; });
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
        }
    }

    /// Posters that arrive while the Library shows fill their cards in place: the page is not built again, and each ends
    /// up drawn and fully faded in, also after a later rebuild. Prints what a rebuild costs beside it.
    #[test]
    fn a_poster_arriving_fills_its_card_without_a_rebuild() {
        let app = App::new(AppSpec::without_init("t", (384.0, 832.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let cards: Vec<Card> = (0..90).map(|i| Card { key: format!("movie-{i}"), title: format!("Film {i}"), year: Some(2000), poster: Some(format!("/p{i}.jpg")), tmdb: Some(i), owned: true, ..Default::default() }).collect();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        for card in &cards {
            s.images.slots.borrow_mut().insert(ui::card_image(card, false).unwrap(), ImageSlot { image: None, prev: None, used: 0, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 0 });
        }
        s.library = Some(Library { owned: cards.clone(), ..Default::default() });
        s.dest = Dest::Library;
        let mut rt = rune::Runtime::new(s, ui::view, (384.0, 832.0), rune::Env::new(true, 3.75));
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        let waiting: Vec<(String, Filling)> = rt.state.images.filling.borrow().iter().map(|(u, f)| (u.clone(), f.clone())).collect();
        assert!(waiting.len() >= 3, "the cards on screen wait for their posters: {}", waiting.len());
        assert!(rt.state.images.built_blank.borrow().is_empty(), "nothing else does");
        let (views, mut fill) = (rt.core().commit.view_commits(), Vec::new());
        for (n, (url, f)) in waiting.iter().enumerate() {
            let mut png = Vec::new();
            image::RgbaImage::from_pixel(100, 150, image::Rgba([n as u8 * 9, 80, 40, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
            let mut key = [0u8; 32]; key[0] = n as u8 + 1;
            let (image, filled) = net::PreparedImage { key, bytes: png.into(), edge: None }.load_into(&cache, &f.pixels);
            assert!(filled, "a new picture takes the handle");
            f.shown.set(1.0);
            image.wait().unwrap();
            assert_eq!(f.pixels.size(), (100, 150), "the card's own handle holds it");
            rt.state.images.slots.borrow_mut().get_mut(url).unwrap().image = Some(image);
            let t = rune::time::Instant::now();
            rt.frame(1.0 / 60.0);
            fill.push(t.elapsed().as_secs_f64() * 1e6);
        }
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        assert_eq!(rt.core().commit.view_commits(), views, "no rebuild");
        let mut rebuild = Vec::new();
        for _ in 0..20 {
            rt.update(|_, _| {});
            let t = rune::time::Instant::now();
            rt.frame(1.0 / 60.0);
            rebuild.push(t.elapsed().as_secs_f64() * 1e6);
        }
        assert!(rt.core().commit.view_commits() > views, "that was one");
        let median = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); v[v.len() / 2] };
        println!("a poster arriving: {:.0} us; a rebuild: {:.0} us", median(&mut fill), median(&mut rebuild));
        // The same picture under another URL is not decoded twice, and can't move into a second handle.
        let mut key = [0u8; 32]; key[0] = 1;
        let other = rune::Pixels::new();
        assert!(!net::PreparedImage { key, bytes: Vec::new().into(), edge: None }.load_into(&cache, &other).1);
    }

    /// A cold start on Home (2026-12-29): the cards there at the first frame wanted another size of picture at the second.
    #[test]
    fn a_card_on_screen_asks_again_when_its_picture_changes() {
        let app = App::new(AppSpec::without_init("t", (384.0, 832.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let card = |p: &str| Card { key: "movie-1".into(), title: "Film".into(), year: Some(2000), poster: Some(p.into()), tmdb: Some(1), owned: true, ..Default::default() };
        let urls = [card("/a.jpg"), card("/b.jpg")].map(|c| ui::card_image(&c, false).unwrap());
        for url in &urls {
            s.images.slots.borrow_mut().insert(url.clone(), ImageSlot { image: None, prev: None, used: 0, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 0 });
        }
        s.library = Some(Library { owned: vec![card("/a.jpg")], ..Default::default() });
        s.dest = Dest::Library;
        let mut rt = rune::Runtime::new(s, ui::view, (384.0, 832.0), rune::Env::new(true, 3.75));
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.images.is_visible_url(&urls[0]), "the card is on screen");
        rt.update(|s, _| s.library = Some(Library { owned: vec![card("/b.jpg")], ..Default::default() }));
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.images.is_visible_url(&urls[1]), "and so is its new picture");
    }

    #[test]
    fn waves_tile_is_opaque_and_moves() {
        let inks = ink_tones([0.55, 0.4, 0.3]);
        let a = waves_tile_bytes(&inks, 0.0);
        let b = waves_tile_bytes(&inks, 1.5);
        assert_eq!(a.len(), WAVES_TILE_W as usize * WAVES_TILE_H as usize * 4);
        assert!(a.chunks_exact(4).all(|p| p[3] == 255));
        assert_ne!(a, b);
        // Triangle wave stays in range over a sweep of phases.
        for i in 0..1000 {
            let v = waves_tri(i as f32 * 0.37 - 100.0);
            assert!((-1.0..=1.0).contains(&v));
        }
    }

    #[test]
    fn queue_retry_delay_doubles_to_cap() {
        let ms = |n| queue_retry_delay(n).as_millis() as u64;
        assert_eq!(ms(0), 250);
        assert_eq!(ms(1), 500);
        assert_eq!(ms(2), 1000);
        assert_eq!(ms(3), 2000);
        assert_eq!(ms(4), 4000);
        assert_eq!(ms(12), 4000);
        assert_eq!(ms(u8::MAX), 4000);
    }

    #[test]
    fn decode_retry_delay_doubles_to_a_minute_cap() {
        let s = |n| decode_retry_delay(n).as_secs();
        assert_eq!(s(0), 5);
        assert_eq!(s(1), 10);
        assert_eq!(s(2), 20);
        assert_eq!(s(3), 40);
        assert_eq!(s(4), 60); // 80 s would exceed the cap
        assert_eq!(s(12), 60);
        assert_eq!(s(u8::MAX), 60);
    }

    #[test]
    fn title_lookups_match_the_old_scan_predicates() {
        let item = |state: &str, kind: &str, tmdb: Option<i64>, season: Option<i32>, episode: Option<i32>| {
            DownloadItem { state: state.into(), kind: kind.into(), tmdb, season, episode, ..Default::default() }
        };
        let downloads = vec![
            item("done", "movie", Some(1), None, None),
            item("done", "episode", Some(2), Some(3), Some(4)),
            item("running", "episode", Some(2), Some(3), Some(5)),
            item("queued", "movie", Some(9), None, None),
            item("failed", "movie", Some(8), None, None),
            item("done", "movie", None, None, None),
        ];
        let watchlist = vec![
            Card { tmdb: Some(7), show: true, ..Default::default() },
            Card { tmdb: Some(7), show: false, ..Default::default() },
            Card { tmdb: None, show: true, ..Default::default() },
        ];
        let lookups = build_title_lookups(&downloads, &watchlist);
        // Titles: (is-episode-kind, tmdb); a tmdb-less done copy still sets `any_done`.
        assert!(lookups.downloaded_titles.contains(&(false, 1)));
        assert!(lookups.downloaded_titles.contains(&(true, 2)));
        assert!(!lookups.downloaded_titles.contains(&(true, 1)));
        assert!(lookups.downloading_titles.contains(&(true, 2)));
        assert!(lookups.downloading_titles.contains(&(false, 9)));
        assert!(!lookups.downloaded_titles.contains(&(false, 8)));
        assert!(lookups.any_done);
        // Episodes: (tmdb, season, episode), done and busy kept apart.
        assert!(lookups.downloaded_episodes.contains(&(2, 3, 4)));
        assert!(!lookups.downloaded_episodes.contains(&(2, 3, 5)));
        assert!(lookups.downloading_episodes.contains(&(2, 3, 5)));
        // Watchlist: (show, tmdb), tmdb-less entries dropped.
        assert!(lookups.watchlist.contains(&(true, 7)));
        assert!(lookups.watchlist.contains(&(false, 7)));
        assert_eq!(lookups.watchlist.len(), 2);
        // Empty inputs stay empty (the pre-load state).
        let empty = build_title_lookups(&[], &[]);
        assert!(!empty.any_done && empty.watchlist.is_empty() && empty.downloaded_titles.is_empty());
    }

    // ---- cached listings: the pure passes must reproduce the old per-build passes exactly ----

    fn listing_cards() -> Vec<Card> {
        let card = |title: &str, show: bool, genres: &[&str], lang: Option<&str>, added: i64,
                    year: Option<i64>, rating: Option<f64>, owned: bool, playlists: bool, nsfw: bool| Card {
            title: title.into(), show,
            genres: genres.iter().map(|g| g.to_string()).collect(),
            original_language: lang.map(Into::into),
            added, year, rating, owned, playlists, nsfw,
            ..Default::default()
        };
        vec![
            card("beta", false, &["Drama"], Some("en"), 5, Some(2020), Some(8.0), true, false, false),
            card("Alpha", false, &["Drama", "Comedy"], Some("en"), 9, Some(2023), Some(7.5), false, true, false),
            card("alpha", true, &["Animation", "Drama"], Some("ja"), 9, Some(2023), Some(7.5), true, true, false),
            card("Gamma", true, &["Animation"], Some("en"), 1, None, None, false, true, false),
            card("Delta", false, &["Comedy"], Some("en"), 7, Some(2019), Some(9.0), true, true, true),
            card("Epsilon", true, &["Drama"], None, 3, Some(2021), Some(6.0), false, false, true),
        ]
    }

    /// The old `filterable_refs` + `genre_counts_refs` + Library chip-count pass, as titles.
    fn ref_filterable(cards: &[Card], type_filter: u8, show_anime: bool, show_nsfw: bool)
        -> (Vec<String>, [usize; 5], Vec<(String, usize)>) {
        let visible = |c: &Card| (show_anime || !c.anime()) && (show_nsfw || !c.nsfw);
        let type_ok = |c: &Card| match type_filter { 1 => !c.show, 2 => c.show, _ => true };
        let refs: Vec<&Card> = cards.iter().filter(|c| type_ok(c) && visible(c)).collect();
        let titles = refs.iter().map(|c| c.title.clone()).collect();
        let mut counts: Vec<(String, usize)> = Vec::new();
        for g in refs.iter().flat_map(|c| c.genres.iter()) {
            match counts.iter_mut().find(|(n, _)| *n == *g) { Some((_, k)) => *k += 1, None => counts.push((g.clone(), 1)) }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1));
        let (mut all, mut mov, mut sho, mut ani, mut nsf) = (0usize, 0usize, 0usize, 0usize, 0usize);
        for c in cards {
            let (is_anime, is_nsfw) = (c.anime(), c.nsfw);
            let vis = (show_anime || !is_anime) && (show_nsfw || !is_nsfw);
            if vis { all += 1; if c.show { sho += 1; } else { mov += 1; } }
            if type_ok(c) {
                if (show_nsfw || !is_nsfw) && is_anime { ani += 1; }
                if (show_anime || !is_anime) && is_nsfw { nsf += 1; }
            }
        }
        (titles, [all, mov, sho, ani, nsf], counts)
    }

    /// The old `sorted_refs`, as titles.
    fn ref_sorted(cards: &[Card], type_filter: u8, show_anime: bool, show_nsfw: bool,
                  genres: &[String], match_all: bool, sort: u8) -> Vec<String> {
        let visible = |c: &Card| (show_anime || !c.anime()) && (show_nsfw || !c.nsfw);
        let mut refs: Vec<&Card> = cards.iter().filter(|c| {
            let type_ok = match type_filter { 1 => !c.show, 2 => c.show, _ => true };
            type_ok && visible(c)
        }).collect();
        if !genres.is_empty() {
            if match_all { refs.retain(|c| genres.iter().all(|g| c.genres.contains(g))); }
            else { refs.retain(|c| c.genres.iter().any(|g| genres.contains(g))); }
        }
        match sort {
            1 => refs.sort_by_cached_key(|c| c.title.to_lowercase()),
            2 => refs.sort_by_key(|c| -c.year.unwrap_or(0)),
            3 => refs.sort_by(|a, b| b.rating.unwrap_or(0.0).total_cmp(&a.rating.unwrap_or(0.0))),
            _ => refs.sort_by_key(|c| -c.added),
        }
        refs.iter().map(|c| c.title.clone()).collect()
    }

    #[test]
    fn filterable_listing_matches_the_old_passes() {
        let cards = listing_cards();
        for type_filter in 0..4u8 {
            for show_anime in [false, true] {
                for show_nsfw in [false, true] {
                    let d = compute_filterable(&cards, type_filter, show_anime, show_nsfw, false);
                    let (titles, counts, genres) = ref_filterable(&cards, type_filter, show_anime, show_nsfw);
                    let ctx = format!("type {type_filter} anime {show_anime} nsfw {show_nsfw}");
                    assert_eq!(d.idx.iter().map(|&i| cards[i as usize].title.clone()).collect::<Vec<_>>(), titles, "{ctx}");
                    assert_eq!(d.lib_counts[..5], counts, "{ctx}");
                    assert_eq!(d.genre_counts, genres, "{ctx}");
                }
            }
        }
    }

    #[test]
    fn unwatched_leaves_out_what_was_seen_to_the_end() {
        let mut cards = listing_cards();
        let films = cards.iter().filter(|c| !c.show).count();
        let shows = cards.len() - films;
        cards.iter_mut().find(|c| !c.show).unwrap().watched = true;
        let of = |chip: u8, on: bool| compute_filterable(&cards, chip, true, true, on);
        assert_eq!((of(0, false).idx.len(), of(0, false).lib_counts[5]), (cards.len(), cards.len() - 1), "off, the switch says how many it would leave");
        let on = of(0, true);
        assert!(on.idx.iter().all(|&i| !cards[i as usize].watched));
        assert_eq!(on.lib_counts[..3], [cards.len() - 1, films - 1, shows], "the chips count what is left");
        assert_eq!((of(1, true).idx.len(), of(1, true).lib_counts[5]), (films - 1, films - 1));
        assert_eq!(of(2, true).idx.len(), shows);
    }

    #[test]
    fn sorted_listing_matches_sorted_refs() {
        let cards = listing_cards();
        let genre_sets: Vec<Vec<String>> = vec![
            vec![],
            vec!["Drama".into()],
            vec!["Drama".into(), "Comedy".into()],
            vec!["Animation".into()],
            vec!["Nope".into()],
        ];
        for sort in 0..4u8 {
            for genres in &genre_sets {
                for match_all in [false, true] {
                    let f = compute_filterable(&cards, 0, true, true, false);
                    let got: Vec<String> = compute_sorted_owned(&cards, &f.idx, genres, match_all, sort)
                        .iter().map(|&i| cards[i as usize].title.clone()).collect();
                    let want = ref_sorted(&cards, 0, true, true, genres, match_all, sort);
                    assert_eq!(got, want, "sort {sort} genres {genres:?} all {match_all}");
                }
            }
        }
        // …and over a filtered (shows-only, toggles-off) input.
        let f = compute_filterable(&cards, 2, false, false, false);
        let genres = vec!["Drama".to_string()];
        let got: Vec<String> = compute_sorted_owned(&cards, &f.idx, &genres, false, 1)
            .iter().map(|&i| cards[i as usize].title.clone()).collect();
        assert_eq!(got, ref_sorted(&cards, 2, false, false, &genres, false, 1));
    }

    #[test]
    fn search_listing_matches_the_old_inline_filter() {
        let cards = listing_cards();
        for scope in 0..2u8 {
            for ty in 0..4u8 {
                let got: Vec<String> = compute_search(&cards, scope, ty)
                    .iter().map(|&i| cards[i as usize].title.clone()).collect();
                let want: Vec<String> = cards.iter().filter(|c| {
                    (scope == 0 || (scope == 1 && c.owned))
                        && (ty == 0 || (ty == 1 && !c.show) || (ty == 2 && c.show))
                }).map(|c| c.title.clone()).collect();
                assert_eq!(got, want, "scope {scope} type {ty}");
            }
        }
    }

    #[test]
    fn personal_listings_match_the_old_inline_sorts() {
        let cards = listing_cards();
        for kind in 0..3u8 {
            for sort in 0..4u8 {
                let got: Vec<String> = compute_watchlist(&cards, kind, sort)
                    .iter().map(|&i| cards[i as usize].title.clone()).collect();
                let mut refs: Vec<&Card> = cards.iter().filter(|c| kind == 0 || c.show == (kind == 2)).collect();
                match sort {
                    1 => refs.sort_by_cached_key(|c| c.title.to_lowercase()),
                    2 => refs.sort_by_key(|c| std::cmp::Reverse(c.year.unwrap_or(0))),
                    3 => refs.sort_by(|a, b| b.rating.unwrap_or(0.0).total_cmp(&a.rating.unwrap_or(0.0))),
                    _ => {}
                }
                assert_eq!(got, refs.iter().map(|c| c.title.clone()).collect::<Vec<_>>(), "watchlist kind {kind} sort {sort}");
            }
        }
        let items: Vec<Watching> = cards.iter().map(|c| Watching {
            name: c.title.clone(), card: c.clone(), updated_at: c.added * 10, ..Default::default()
        }).collect();
        for kind in 0..3u8 {
            for sort in 0..4u8 {
                let got: Vec<String> = compute_watching(&items, kind, sort)
                    .iter().map(|&i| items[i as usize].name.clone()).collect();
                let mut refs: Vec<&Watching> = items.iter().filter(|it| kind == 0 || it.card.show == (kind == 2)).collect();
                match sort {
                    1 => refs.sort_by_cached_key(|it| it.name.to_lowercase()),
                    2 => refs.sort_by_key(|it| std::cmp::Reverse(it.card.year.unwrap_or(0))),
                    3 => refs.sort_by(|a, b| b.card.rating.unwrap_or(0.0).total_cmp(&a.card.rating.unwrap_or(0.0))),
                    _ => refs.sort_by_key(|it| std::cmp::Reverse(it.updated_at)),
                }
                assert_eq!(got, refs.iter().map(|it| it.name.clone()).collect::<Vec<_>>(), "watching kind {kind} sort {sort}");
            }
        }
    }

    fn listing_key() -> ListingKey {
        ListingKey {
            rev: 1, src: (0x1000, 6), kind: LIST_SORTED, a: 0, b: 0, c: 0,
            show_anime: true, show_nsfw: false, match_all: false,
            genres: vec!["Drama".into()],
        }
    }

    #[test]
    fn listing_key_changes_with_every_input() {
        let base = listing_key();
        assert_eq!(base, base.clone());
        let mut k = base.clone(); k.rev += 1; assert_ne!(base, k, "source revision");
        let mut k = base.clone(); k.src.0 += 16; assert_ne!(base, k, "source allocation");
        let mut k = base.clone(); k.src.1 += 1; assert_ne!(base, k, "source length");
        let mut k = base.clone(); k.kind = LIST_FILTERABLE; assert_ne!(base, k, "kind");
        let mut k = base.clone(); k.a = 1; assert_ne!(base, k, "type/scope/kind");
        let mut k = base.clone(); k.b = 1; assert_ne!(base, k, "search type / personal sort");
        let mut k = base.clone(); k.c = 1; assert_ne!(base, k, "sort");
        let mut k = base.clone(); k.show_anime = !k.show_anime; assert_ne!(base, k, "anime toggle");
        let mut k = base.clone(); k.show_nsfw = !k.show_nsfw; assert_ne!(base, k, "nsfw toggle");
        let mut k = base.clone(); k.match_all = true; assert_ne!(base, k, "genre match pref");
        let mut k = base.clone(); k.genres.push("Comedy".into()); assert_ne!(base, k, "genres");
        let mut k = base.clone(); k.genres.clear(); assert_ne!(base, k, "genres cleared");
    }

    fn listing_entry(key: ListingKey) -> ListingEntry {
        ListingEntry {
            key,
            cards: Vec::new().into(),
            idx: Vec::new().into(),
            genre_counts: Vec::new().into(),
            lib_counts: [0; 6],
        }
    }

    fn search_key(rev: u64) -> ListingKey {
        ListingKey {
            rev, src: (0x2000, 3), kind: LIST_SEARCH, a: 0, b: 0, c: 0,
            show_anime: false, show_nsfw: false, match_all: false, genres: vec![],
        }
    }

    #[test]
    fn listing_cache_hits_evicts_oldest_per_kind_and_misses_on_new_rev() {
        let mut cache = ListingCache::default();
        cache.insert(listing_entry(search_key(1)));
        cache.insert(listing_entry(search_key(2)));
        assert!(cache.get(&search_key(1)).is_some(), "hit");
        cache.insert(listing_entry(search_key(3))); // search cap 2: evicts rev 2 (oldest)
        assert!(cache.get(&search_key(2)).is_none());
        assert!(cache.get(&search_key(1)).is_some());
        assert!(cache.get(&search_key(3)).is_some());
        assert!(cache.get(&search_key(99)).is_none(), "a bumped revision misses");
        // Filterable entries (cap 4) evict independently of the search entries.
        let fkey = |rev: u64| ListingKey { kind: LIST_FILTERABLE, ..search_key(rev) };
        for rev in 1u64..=4 { cache.insert(listing_entry(fkey(rev))); }
        assert!(cache.get(&fkey(1)).is_some());
        cache.insert(listing_entry(fkey(5)));
        assert!(cache.get(&fkey(2)).is_none(), "oldest filterable evicted");
        assert!(cache.get(&fkey(1)).is_some());
        assert!(cache.get(&search_key(1)).is_some(), "other kinds untouched");
    }

    #[test]
    fn image_priority_for_maps_the_legacy_ahead_flag() {
        assert_eq!(image_priority_for(true), net::ImagePriority::Speculative);
        assert_eq!(image_priority_for(false), net::ImagePriority::Visible);
    }

    #[test]
    fn qr_permission_grace_outlasts_the_dialog_but_not_the_scan_budget() {
        assert!(!qr_permission_timed_out(3.0)); // the old abort point: still waiting
        assert!(!qr_permission_timed_out(29.9));
        assert!(!qr_permission_timed_out(QR_PERMISSION_GRACE_SECS));
        assert!(qr_permission_timed_out(30.1));
        assert!(QR_PERMISSION_GRACE_SECS < QR_SCAN_TIMEOUT_SECS);
        assert_eq!(QR_SCAN_TIMEOUT_SECS, 45.0);
    }

    #[test]
    fn auto_approve_staged_only_fires_on_sign_in_transition_with_a_full_code() {
        // The staged scan: signed out, code held, then the sign-in transition fires it.
        assert!(auto_approve_staged(false, true, "ABCD1234", false));
        assert!(auto_approve_staged(false, true, "AB CD-1234", false)); // read like the check reads it
        // No transition, no fire (every later /health answer is a no-op).
        assert!(!auto_approve_staged(true, true, "ABCD1234", false));
        assert!(!auto_approve_staged(false, false, "ABCD1234", false));
        assert!(!auto_approve_staged(true, false, "ABCD1234", false));
        // An approval already pending is never re-checked over the top.
        assert!(!auto_approve_staged(false, true, "ABCD1234", true));
        // Incomplete/empty staged codes never fire.
        assert!(!auto_approve_staged(false, true, "ABCD123", false));
        assert!(!auto_approve_staged(false, true, "", false));
    }

    #[test]
    fn sign_in_transition_only_fires_on_a_known_sign_in_boundary() {
        // signing_in -> signed_in (phone approval), and standalone/waiting ->
        // signed_in (which the `joined` check misses): both are transitions.
        assert!(sign_in_transition(true, false, true));
        // First /health answer at startup against an already-signed-in core:
        // discovery, not a transition (the setup loads already asked).
        assert!(!sign_in_transition(false, false, true));
        // No move, or out of the account: never a transition.
        assert!(!sign_in_transition(true, true, true));
        assert!(!sign_in_transition(true, false, false));
        assert!(!sign_in_transition(true, true, false));
        assert!(!sign_in_transition(false, false, false));
    }

    #[test]
    fn account_sync_settles_only_with_playlists_home_and_library() {
        assert!(account_sync_settled(true, true, true, true));
        assert!(!account_sync_settled(false, true, true, true));
        assert!(!account_sync_settled(true, false, true, true));
        assert!(!account_sync_settled(true, true, false, true));
        assert!(!account_sync_settled(true, true, true, false));
        assert!(ACCOUNT_SYNC_SECS >= 60.0, "a provider copy takes minutes");
    }

    #[test]
    fn account_response_fresh_requires_latest_check_account() {
        assert!(account_response_fresh(1, 1));
        // A poll answer landing after a newer ask is dropped (overlapping health answers).
        assert!(!account_response_fresh(1, 2));
        // An ask started before sign_out/reload_all is stale once they re-ask.
        assert!(!account_response_fresh(3, 4));
    }

    #[test]
    fn home_response_fresh_requires_latest_ask_in_current_scope() {
        // The latest ask, asked under the current account scope: applies.
        assert!(home_response_fresh(2, 2, 5, 5));
        // §9.2 race: ask A (1) started before the catalogue was ready, ask B (2)
        // answered live first; A landing later is stale even in the same scope —
        // payload equality with B would not have saved it either.
        assert!(!home_response_fresh(1, 2, 5, 5));
        // Asks from a previous account/server scope are stale even when they are
        // still the latest ask for their Home (sign-out / server switch bumped the
        // epoch and re-asked).
        assert!(!home_response_fresh(3, 3, 5, 6));
        // Both superseded: stale on either count.
        assert!(!home_response_fresh(1, 4, 5, 6));
    }

    fn home_ask(request: u64, epoch: u64, expires_at: f64) -> HomeAsk {
        HomeAsk { request, epoch, expires_at }
    }

    #[test]
    fn home_poll_waits_for_outstanding_request_and_retries_after_completion() {
        assert!(HOME_REQUEST_LEASE_SECS > 30.0, "lease must exceed one native request timeout");
        let mut homes = [Some(home_ask(1, 5, 60.0)), None];
        // Repeated poll ticks do not supersede Movies; Shows is independent.
        for now in [0.0, 1.0, 59.0, 59.999] {
            assert!(home_poll_in_flight(homes[0], 5, now));
            assert!(!home_poll_in_flight(homes[1], 5, now));
        }
        assert!(home_response_fresh(1, 1, 5, 5));
        // Completion clears the token before handling either success or error.
        finish_home_request(&mut homes[0], 1, 5);
        assert!(!home_poll_in_flight(homes[0], 5, 1.0));
        homes[0] = Some(home_ask(2, 5, 120.0));
        finish_home_request(&mut homes[0], 2, 5);
        assert!(!home_poll_in_flight(homes[0], 5, 61.0));
    }

    #[test]
    fn home_poll_lease_expires_after_lost_callback_and_allows_replacement() {
        let mut in_flight = Some(home_ask(1, 5, 60.0));
        assert!(home_poll_in_flight(in_flight, 5, 59.9));
        // Exact deadline is expired, so a poll re-asks even without a callback.
        assert!(!home_poll_in_flight(in_flight, 5, 60.0));
        // Replacement gets its own lease; a late callback for request 1 cannot clear it.
        in_flight = Some(home_ask(2, 5, 120.0));
        finish_home_request(&mut in_flight, 1, 5);
        assert_eq!(in_flight, Some(home_ask(2, 5, 120.0)));
        assert!(home_poll_in_flight(in_flight, 5, 119.0));
        finish_home_request(&mut in_flight, 2, 5);
        assert_eq!(in_flight, None);
    }

    #[test]
    fn home_explicit_refresh_and_scope_change_keep_newer_token() {
        let mut in_flight = Some(home_ask(1, 5, 60.0));
        assert!(home_poll_in_flight(in_flight, 5, 1.0));
        // An explicit refresh supersedes the in-flight request, unlike a poll.
        in_flight = Some(home_ask(2, 5, 120.0));
        finish_home_request(&mut in_flight, 1, 5);
        assert_eq!(in_flight, Some(home_ask(2, 5, 120.0)));
        assert!(!home_response_fresh(1, 2, 5, 5));
        assert!(home_poll_in_flight(in_flight, 5, 1.0));

        // The old scope cannot block a poll in the new scope.
        assert!(!home_poll_in_flight(in_flight, 6, 1.0));
        in_flight = Some(home_ask(3, 6, 180.0));
        finish_home_request(&mut in_flight, 2, 5);
        assert_eq!(in_flight, Some(home_ask(3, 6, 180.0)));
        assert!(!home_response_fresh(2, 3, 5, 6));
        finish_home_request(&mut in_flight, 3, 6);
        assert!(!home_poll_in_flight(in_flight, 6, 2.0));
    }

    #[test]
    fn signing_up_takes_this_devices_code_to_the_web_page() {
        assert_eq!(sign_up_page(Some("https://a.invalid/pair#c=ABCD2345&k=KEY")), "https://a.invalid/join#c=ABCD2345&k=KEY&here=1");
        assert!(sign_up_page(None).ends_with("/join") && sign_up_page(Some("")).starts_with("https://"));
    }

    #[test]
    fn account_identity_ignores_status_text_and_pairing_churn() {
        let signing = Account {
            account: "signing_in".into(),
            account_message: "waiting".into(),
            pairing: Some(Pairing { code: "AAAA".into(), fingerprint: "old".into(), link: String::new(), qr: vec!["1".into()] }),
        };
        let refreshed = Account {
            account: "signing_in".into(),
            account_message: "new code".into(),
            pairing: Some(Pairing { code: "BBBB".into(), fingerprint: "new".into(), link: String::new(), qr: vec!["0".into()] }),
        };
        assert!(signing != refreshed);
        assert_eq!(signing.account, refreshed.account);
        // Message/pairing refreshes within one status are benign.
        assert!(!account_identity_changed(Some(signing.account.as_str()), &refreshed.account));
        assert!(!account_identity_changed(Some("signed_in"), "signed_in"));
        // First discovery (None -> known) is not a change.
        assert!(!account_identity_changed(None, "signed_in"));
        // Status transitions are real scope changes.
        assert!(account_identity_changed(Some("signing_in"), "signed_in"));
        assert!(account_identity_changed(Some("signed_in"), "standalone"));
        assert!(account_identity_changed(Some("standalone"), "signed_in"));
    }

    #[test]
    fn home_scope_invalidation_clears_completed_and_old_epoch_asks_without_blocking_retry() {
        let mut in_flight = [Some(home_ask(3, 5, 60.0)), Some(home_ask(4, 4, 60.0))];
        let mut homes = [Some(7u8), Some(8u8)];
        let mut stale = [true, true];
        invalidate_home_scope(&mut in_flight, &mut homes, &mut stale);
        assert_eq!(in_flight, [None, None]);
        assert_eq!(homes, [None, None]);
        assert_eq!(stale, [false, false]);
        // A replacement in the new scope is immediately poll-eligible and cannot be
        // cleared by a late callback from the invalidated scope.
        in_flight[0] = Some(home_ask(5, 6, 120.0));
        finish_home_request(&mut in_flight[0], 3, 5);
        assert_eq!(in_flight[0], Some(home_ask(5, 6, 120.0)));
        assert!(home_poll_in_flight(in_flight[0], 6, 1.0));
        assert!(!home_response_fresh(3, 5, 5, 6));
        assert!(home_response_fresh(5, 5, 6, 6));
    }

    #[test]
    fn account_change_replaces_ready_homes_unless_join_or_transition_loads_them() {
        // A known identity change with no in-flight ask still replaces both ready Homes.
        assert_eq!(homes_to_replace_after_account_change(true, false, false), [true, true]);
        // Joined and transitioned branches already load both once; no duplicate asks.
        assert_eq!(homes_to_replace_after_account_change(true, true, false), [false, false]);
        assert_eq!(homes_to_replace_after_account_change(true, false, true), [false, false]);
        assert_eq!(homes_to_replace_after_account_change(true, true, true), [false, false]);
        // Benign status churn and unchanged answers trigger nothing.
        assert_eq!(homes_to_replace_after_account_change(false, false, false), [false, false]);
        assert_eq!(homes_to_replace_after_account_change(false, true, false), [false, false]);
    }

    #[test]
    fn sample_buf_snapshots_share_prefix_and_grow_independently() {
        let mut buf = SampleBuf::default();
        buf.extend_from_slice(&[1, 2, 3]);
        let snap = buf.snapshot();
        buf.extend_from_slice(&[4, 5]);
        assert_eq!(snap.len(), 3);
        assert_eq!(buf.len(), 5);
        assert_eq!(snap.chunks().flat_map(|c| c.iter().copied()).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(buf.chunks().flat_map(|c| c.iter().copied()).collect::<Vec<_>>(), vec![1, 2, 3, 4, 5]);
        buf.clear();
        assert_eq!(buf.len(), 0);
        assert_eq!(snap.len(), 3);
    }

    fn prune_entry(url: &str, used: u64, generation: u64, epoch: u64, visible: bool, speculative: bool) -> PruneEntry {
        PruneEntry { url: url.to_string(), used, generation, weight: 10, visible, speculative, epoch }
    }

    #[test]
    fn prune_victims_drops_stale_generations_before_current_page() {
        // Current generation 5, current route epoch 2, 10 bytes each. "old-*" last
        // participated in earlier builds; `visible` is on screen now (and the most
        // recently used of all — the old reverse-order victim).
        let entries = vec![
            prune_entry("cur-top", 10, 5, 2, false, false),
            prune_entry("cur-mid", 11, 5, 2, false, false),
            prune_entry("cur-bottom", 12, 5, 2, false, false),
            prune_entry("old-recent", 9, 4, 2, false, false),
            prune_entry("old-cold", 1, 3, 2, false, false),
            prune_entry("stale-route", 8, 5, 1, false, false),
            prune_entry("speculative", 7, 5, 2, false, true),
            prune_entry("visible", 13, 5, 2, true, false),
        ];
        // 80 bytes in, budget 20, keep at least 2: obsolete route first, then unused
        // speculative, then offscreen outside grace, then recent offscreen oldest-used
        // first. The visible slot is never a victim, however recent.
        assert_eq!(
            prune_victims(&entries, 5, 2, 20, 99, 2),
            ["stale-route", "speculative", "old-cold", "old-recent", "cur-top", "cur-mid"],
        );
        // Within budget: nothing drops.
        assert!(prune_victims(&entries, 5, 2, 80, 99, 2).is_empty());
        // Entry cap binds the same way, stopping at the cap.
        assert_eq!(
            prune_victims(&entries, 5, 2, u64::MAX, 3, 2),
            ["stale-route", "speculative", "old-cold", "old-recent", "cur-top"],
        );
        // min_keep is a hard floor on total entries, visible ones included.
        assert_eq!(prune_victims(&entries, 5, 2, 0, 0, 5), ["stale-route", "speculative", "old-cold"]);
        // Even a zero budget cannot evict the visible slot: every other entry goes,
        // the visible one stays (the cache runs over instead).
        let victims = prune_victims(&entries, 5, 2, 0, 0, 0);
        assert_eq!(victims.len(), entries.len() - 1);
        assert!(!victims.iter().any(|url| url == "visible"));
        // Unpinned (the `JASKTV_PRUNE_VISIBLE_PIN=0` experiment): the visible slot is
        // evictable in class order — current-generation entries go oldest-used first,
        // so it falls after every class-3 entry here (zero budget evicts all).
        let unpinned = prune_victims_with_pin(&entries, 5, 2, 0, 0, 0, false);
        assert_eq!(unpinned.len(), entries.len());
        assert_eq!(unpinned.last().map(String::as_str), Some("visible"));
        // Explicit pin behaves exactly like the stock `prune_victims`.
        assert_eq!(
            prune_victims_with_pin(&entries, 5, 2, 20, 99, 2, true),
            prune_victims(&entries, 5, 2, 20, 99, 2),
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_under_budget_prune_builds_no_entries() {
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let img = cache.rgba(1, 1, vec![1u8; 4]);
        img.wait().unwrap();
        let mut images = Images::blank();
        // More than min_keep on every platform, well under the byte budget and entry cap.
        for i in 0..100u64 {
            images.slots.borrow_mut().insert(format!("u{i}"), ImageSlot {
                image: Some(img.clone()), prev: None, used: i, generation: 0, epoch: 0,
                retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: i,
            });
        }
        PRUNE_ENTRIES_BUILT.with(|c| c.set(0));
        images.prune(100.0);
        assert_eq!(PRUNE_ENTRIES_BUILT.with(|c| c.get()), 0, "no URL clones or entries under budget");
        assert_eq!(images.slots.borrow().len(), 100);
        // The same rule is what stops prune_victims_with_pin.
        assert!(!prune_needed(100, 10, 100, 10, 5));
        assert!(prune_needed(101, 10, 100, 10, 5));
        assert!(prune_needed(100, 11, 100, 10, 5));
        assert!(!prune_needed(u64::MAX, 5, 100, 10, 5));
    }

    #[test]
    fn a_backdrop_left_behind_goes_before_the_posters() {
        let mut entries: Vec<_> = (0..5).map(|i| prune_entry(&format!("poster-{i}"), i, 1, 1, false, false)).collect();
        entries.push(PruneEntry { weight: 20 << 20, ..prune_entry("backdrop", 9, 1, 1, false, false) });
        assert_eq!(prune_victims(&entries, 5, 2, 1 << 20, 99, 0), ["backdrop"]);
    }

    #[test]
    fn experiment_switch_parsers_keep_stock_defaults() {
        // GPU-only decode: only an explicit 0 turns it off; unset keeps stock true.
        assert!(parse_gpu_only(None));
        assert!(parse_gpu_only(Some("1")));
        assert!(parse_gpu_only(Some("garbage")));
        assert!(!parse_gpu_only(Some("0")));
        assert!(!parse_gpu_only(Some(" 0 ")));
        // Visible prune pin: only an explicit 0 lifts it; unset keeps the pin.
        assert!(parse_prune_visible_pin(None));
        assert!(parse_prune_visible_pin(Some("1")));
        assert!(parse_prune_visible_pin(Some("garbage")));
        assert!(!parse_prune_visible_pin(Some("0")));
    }

    #[test]
    fn visible_owners_refcount_release_stale_and_clear_on_route_change() {
        let images = Images::blank();
        images.begin_view(); // generation 1
        // Two owners showing the same URL (e.g. the same poster in two shelves):
        // releasing one leaves the URL visible-owned.
        images.register_visible("shelf-a|u1", "u1");
        images.register_visible("shelf-b|u1", "u1");
        assert!(images.is_visible_url("u1"));
        images.unregister_visible("shelf-a|u1", "u1");
        assert!(images.is_visible_url("u1"));
        images.unregister_visible("shelf-b|u1", "u1");
        assert!(!images.is_visible_url("u1"));
        // A repeated registration needs a repeated release (counted owners).
        images.register_visible("shelf-a|u1", "u1");
        images.register_visible("shelf-a|u1", "u1");
        images.unregister_visible("shelf-a|u1", "u1");
        assert!(images.is_visible_url("u1"));
        images.unregister_visible("shelf-a|u1", "u1");
        assert!(!images.is_visible_url("u1"));
        // An owner whose element is never built again (virtual unmount without
        // on_visible(false)) survives one grace generation, then is released.
        images.register_visible("gone|u2", "u2"); // confirmed at generation 1
        images.begin_view(); // generation 2: previous build still counts
        assert!(images.is_visible_url("u2"));
        images.begin_view(); // generation 3: not confirmed in generation 2
        assert!(!images.is_visible_url("u2"));
        // note_present keeps an owner alive across builds.
        images.register_visible("kept|u3", "u3"); // generation 3
        images.begin_view(); // generation 4
        assert!(images.is_visible_url("u3"));
        images.note_present("kept|u3", "u3"); // built again at generation 4
        images.begin_view(); // generation 5
        assert!(images.is_visible_url("u3"));
        images.begin_view(); // generation 6: grace over
        assert!(!images.is_visible_url("u3"));
        // Route change releases every owner and advances the epoch, so retained slots
        // from the old route prune first.
        images.register_visible("page|u4", "u4");
        assert!(images.is_visible_url("u4"));
        images.on_route_change();
        assert!(!images.is_visible_url("u4"));
        assert_eq!(images.route_epoch.get(), 1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn reconcile_visible_scans_slots_only_when_the_visible_set_changes() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), ui::view));
        let mut images = Images::blank();
        images.begin_view();
        images.register_visible("card|u1", "u1");
        images.slots.borrow_mut().insert("u1".into(), ImageSlot {
            image: None, prev: None, used: 0, generation: 1, epoch: 0,
            retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 1,
        });
        VISIBLE_LOOKUPS.with(|c| c.set(0));
        images.reconcile_visible(&app.handle());
        assert_eq!(VISIBLE_LOOKUPS.with(|c| c.get()), 1, "a newly visible URL is checked once");
        VISIBLE_LOOKUPS.with(|c| c.set(0));
        images.reconcile_visible(&app.handle());
        assert_eq!(VISIBLE_LOOKUPS.with(|c| c.get()), 0, "nothing changed: no scan on the next poll");
        // A newly shown URL without a slot is found, and keeps being looked for
        // until its request can make a slot.
        images.register_visible("card|u2", "u2");
        VISIBLE_LOOKUPS.with(|c| c.set(0));
        images.reconcile_visible(&app.handle());
        assert_eq!(VISIBLE_LOOKUPS.with(|c| c.get()), 2, "the new URL is checked beside the first");
        VISIBLE_LOOKUPS.with(|c| c.set(0));
        images.reconcile_visible(&app.handle());
        assert_eq!(VISIBLE_LOOKUPS.with(|c| c.get()), 2, "a visible URL that still has no slot is retried");
        images.slots.borrow_mut().insert("u2".into(), ImageSlot {
            image: None, prev: None, used: 0, generation: 1, epoch: 0,
            retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 2,
        });
        VISIBLE_LOOKUPS.with(|c| c.set(0));
        images.reconcile_visible(&app.handle());
        assert_eq!(VISIBLE_LOOKUPS.with(|c| c.get()), 2, "the retry scans once more");
        VISIBLE_LOOKUPS.with(|c| c.set(0));
        images.reconcile_visible(&app.handle());
        assert_eq!(VISIBLE_LOOKUPS.with(|c| c.get()), 0);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn reconcile_visible_leaves_stale_owner_sweeping_to_view_builds() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), ui::view));
        let mut images = Images::blank();
        images.begin_view(); // generation 1
        images.register_visible("card|u1", "u1");
        images.slots.borrow_mut().insert("u1".into(), ImageSlot {
            image: None, prev: None, used: 0, generation: 1, epoch: 0,
            retry_at: Some(rune::time::Instant::now()), retries: 0, priority: net::ImagePriority::Visible, token: 1,
        });
        // A poll after the view generation moved on no longer sweeps owners itself.
        images.generation.set(5);
        images.reconcile_visible(&app.handle());
        assert!(images.is_visible_url("u1"), "reconcile_visible must not release owners");
        // The next view build releases the stale owner as before.
        images.begin_view(); // generation 6: owner from generation 1 is stale
        assert!(!images.is_visible_url("u1"));
    }

    #[test]
    fn route_change_drops_empty_slots() {
        let images = Images::blank();
        images.slots.borrow_mut().insert(
            "https://example.test/poster.jpg".into(),
            ImageSlot { image: None, prev: None, used: 1, generation: 0, epoch: 0, retry_at: Some(rune::time::Instant::now()), retries: 3, priority: net::ImagePriority::Visible, token: 1 },
        );
        assert_eq!(images.slots.borrow().len(), 1);
        images.on_route_change();
        assert!(images.slots.borrow().is_empty());
    }

    #[test]
    fn owner_base_strips_the_url_suffix_only() {
        assert_eq!(owner_base_of("card|https://x/p.jpg", "https://x/p.jpg"), "card");
        assert_eq!(owner_base_of("card|logo|https://x/l.png", "https://x/l.png"), "card|logo");
        assert_eq!(owner_base_of("card-still|https://x/s.jpg", "https://x/s.jpg"), "card-still");
        // Shelf-position owner + stable card identity + rendition tag (the ui.rs
        // `art_owner_base` shape): stripping the URL yields the exact fallback
        // base the lookup used, tag included.
        assert_eq!(owner_base_of("discover-0|movie:42|poster|https://x/p.jpg", "https://x/p.jpg"), "discover-0|movie:42|poster");
        assert_eq!(owner_base_of("discover-0|movie:42|wide|https://x/w.jpg", "https://x/w.jpg"), "discover-0|movie:42|wide");
        assert_eq!(owner_base_of("discover-0|movie:42|logo|https://x/l.png", "https://x/l.png"), "discover-0|movie:42|logo");
        // No trailing "|url": already a base.
        assert_eq!(owner_base_of("card", "https://x/p.jpg"), "card");
        assert_eq!(owner_base_of("card|other", "https://x/p.jpg"), "card|other");
    }

    #[test]
    fn pick_display_prefers_healthy_current_then_healthy_prev() {
        // (value, healthy) pairs stand in for (Image, decoded_successfully()).
        let pick = |cur: Option<&(i32, bool)>, prev: Option<&(i32, bool)>| {
            pick_display(cur, prev, |v: &(i32, bool)| v.1).map(|v| v.0)
        };
        let ok1 = (1, true);
        let ok2 = (2, true);
        let bad2 = (2, false);
        assert_eq!(pick(Some(&ok1), Some(&ok2)), Some(1)); // healthy current wins
        assert_eq!(pick(Some(&bad2), Some(&ok1)), Some(1)); // decode error: prev shows
        assert_eq!(pick(None, Some(&ok1)), Some(1)); // retrying: prev shows
        assert_eq!(pick(Some(&bad2), None), Some(2)); // nothing healthy: current as-is
        assert_eq!(pick(None, None), None);
    }

    #[test]
    fn next_prev_only_a_healthy_replacement_takes_over() {
        // (id, healthy) stand in for (Image::id, decoded_successfully()), like the
        // pick_display test above; the third argument is the just-loaded image.
        let pick = |cur: Option<&(i32, bool)>, prev: Option<&(i32, bool)>, loaded: &(i32, bool)| {
            next_prev(cur, prev, loaded, |v: &(i32, bool)| v.1, |a: &(i32, bool), b: &(i32, bool)| a.0 == b.0).map(|v| v.0)
        };
        let ok1 = (1, true);
        let ok2 = (2, true);
        let bad2 = (2, false);
        let last_good = (9, true);
        assert_eq!(pick(Some(&ok1), None, &ok2), Some(1)); // healthy current becomes prev
        assert_eq!(pick(Some(&ok1), Some(&last_good), &ok2), Some(1)); // ...replacing the older prev
        assert_eq!(pick(Some(&ok1), Some(&last_good), &ok1), Some(9)); // same image reloaded: prev kept, no duplicate
        // The second-decode-failure shapes: no current (sweep took the errored
        // image) or an errored current must not clobber the last-good prev.
        assert_eq!(pick(None, Some(&last_good), &bad2), Some(9));
        assert_eq!(pick(Some(&bad2), Some(&last_good), &bad2), Some(9));
        assert_eq!(pick(None, None, &ok2), None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn retry_sweep_visits_each_slot_once_and_finds_decode_and_due_retries() {
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let bad = cache.load_keyed([9; 32], std::sync::Arc::<[u8]>::from(vec![255u8, 254, 253]));
        assert!(bad.wait().is_err() && bad.error().is_some());
        let now = rune::time::Instant::now();
        let slot = |image: Option<Image>, retry_at: Option<rune::time::Instant>, token: u64| ImageSlot {
            image, prev: None, used: 0, generation: 0, epoch: 0, retry_at, retries: 1,
            priority: net::ImagePriority::Nearby, token,
        };
        let mut slots: HashMap<String, ImageSlot> = HashMap::new();
        slots.insert("bad".into(), slot(Some(bad), None, 11));
        slots.insert("due".into(), slot(None, Some(now - std::time::Duration::from_millis(1)), 22));
        slots.insert("later".into(), slot(None, Some(now + std::time::Duration::from_secs(30)), 33));
        let visited = std::cell::Cell::new(0usize);
        let mut decode_retry = HashMap::new();
        let (due, earliest, again) = retry_sweep(
            slots.iter_mut().inspect(|_| visited.set(visited.get() + 1)),
            Some(&cache), &mut decode_retry, now,
        );
        assert_eq!(visited.get(), 3, "one visit per slot, not a second pass");
        assert_eq!(due, [("due".to_string(), net::ImagePriority::Nearby)]);
        assert_eq!(decode_retry.get("bad"), Some(&11));
        assert!(slots["bad"].image.is_none());
        assert_eq!(slots["bad"].retry_at, Some(now + decode_retry_delay(1)));
        assert_eq!(earliest, slots["bad"].retry_at, "the earlier of the decode retry and the later deadline");
        assert!(again, "a retry is pending after the sweep");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn retry_due_skips_the_slot_scan_until_a_slot_changes() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), ui::view));
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let ok = cache.rgba(1, 1, vec![1u8; 4]);
        ok.wait().unwrap();
        images.cache = Some(cache);
        images.slots.borrow_mut().insert("ok".into(), ImageSlot {
            image: Some(ok), prev: None, used: 0, generation: 0, epoch: 0,
            retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 1,
        });
        RETRY_SLOTS_VISITED.with(|c| c.set(0));
        assert!(images.retry_due(&app.handle()).is_none());
        assert_eq!(RETRY_SLOTS_VISITED.with(|c| c.get()), 1, "the first poll checks the settled slot once");
        RETRY_SLOTS_VISITED.with(|c| c.set(0));
        assert!(images.retry_due(&app.handle()).is_none());
        assert_eq!(RETRY_SLOTS_VISITED.with(|c| c.get()), 0, "a healthy slot is not rescanned every poll");
        // A retry scheduled by the request path (cache gone, retry due) arms the scan
        // again, and its deadline still reaches poll.
        let now = rune::time::Instant::now();
        images.cache = None;
        images.slots.borrow_mut().insert("due".into(), ImageSlot {
            image: None, prev: None, used: 0, generation: 0, epoch: 0,
            retry_at: Some(now - std::time::Duration::from_millis(1)), retries: 0,
            priority: net::ImagePriority::Visible, token: 2,
        });
        assert!(images.request_prio(&app.handle(), "due", net::ImagePriority::Visible).is_none());
        RETRY_SLOTS_VISITED.with(|c| c.set(0));
        assert!(images.retry_due(&app.handle()).is_some(), "the deferred retry keeps its wake");
        assert_eq!(RETRY_SLOTS_VISITED.with(|c| c.get()), 2, "both slots are scanned after a retry was scheduled");
        RETRY_SLOTS_VISITED.with(|c| c.set(0));
        assert!(images.retry_due(&app.handle()).is_some(), "and the pending deadline is still found next poll");
        assert_eq!(RETRY_SLOTS_VISITED.with(|c| c.get()), 2);
    }

    #[test]
    fn slot_prune_weight_counts_prev_once() {
        // (id, weight) pairs; same-image is id equality.
        let weight = |image: Option<&(i32, u64)>, prev: Option<&(i32, u64)>| {
            slot_prune_weight(image, prev, |v: &(i32, u64)| v.1, |a: &(i32, u64), b: &(i32, u64)| a.0 == b.0)
        };
        let cur = (1, 10);
        let same = (1, 10);
        let older = (2, 7);
        assert_eq!(weight(Some(&cur), Some(&older)), 17); // current + distinct prev
        assert_eq!(weight(Some(&cur), Some(&same)), 10); // same handle twice: counted once
        assert_eq!(weight(None, Some(&older)), 7); // retrying slot: prev alone
        assert_eq!(weight(None, None), 0);
    }

    #[test]
    fn tagged_fallback_bases_survive_the_stale_sweep() {
        // Continue halves and network logos register "{base}|{url}" where the
        // base carries the rendition tag; the sweep derives that same base, so
        // the stored last-good image is retained while the owner is live (and
        // a replacement card at the same shelf position, with a different
        // stable key in its base, never inherits it).
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let poster = cache.rgba(1, 1, vec![1u8; 4]);
        let wide = cache.rgba(1, 1, vec![2u8; 4]);
        images.cache = Some(cache);
        images.begin_view(); // generation 1
        images.register_visible("discover-0|movie:42|poster|u1", "u1");
        images.register_visible("discover-0|movie:42|wide|u2", "u2");
        images.store_fallback("discover-0|movie:42|poster", "u1", &poster);
        images.store_fallback("discover-0|movie:42|wide", "u2", &wide);
        images.begin_view(); // generation 2: grace generation, owners still live
        assert_eq!(images.fallback_for("discover-0|movie:42|poster").map(|i| i.id()), Some(poster.id()));
        assert_eq!(images.fallback_for("discover-0|movie:42|wide").map(|i| i.id()), Some(wide.id()));
        // The next title landing at discover-0 has a different base.
        assert!(images.fallback_for("discover-0|movie:43|poster").is_none());
        images.begin_view(); // generation 3: owners never built again, swept with their fallbacks
        assert!(images.fallback_for("discover-0|movie:42|poster").is_none());
        assert!(images.fallback_for("discover-0|movie:42|wide").is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn rebuilt_card_keeps_its_fallback_without_rewriting_it() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), ui::view));
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let first = cache.rgba(1, 1, vec![1u8; 4]);
        let second = cache.rgba(1, 1, vec![2u8; 4]);
        first.wait().unwrap();
        second.wait().unwrap();
        images.cache = Some(cache);
        images.begin_view();
        images.register_visible("card|u1", "u1");
        images.slots.borrow_mut().insert("u1".into(), ImageSlot {
            image: Some(first.clone()), prev: None, used: 0, generation: 1, epoch: 0,
            retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 1,
        });
        FALLBACK_WRITES.with(|c| c.set(0));
        assert_eq!(images.visible_image_fb(&app.handle(), "card", "u1").map(|i| i.id()), Some(first.id()));
        images.begin_view();
        assert_eq!(images.visible_image_fb(&app.handle(), "card", "u1").map(|i| i.id()), Some(first.id()));
        assert_eq!(FALLBACK_WRITES.with(|c| c.get()), 1, "the same picture on the rebuilt card reuses its fallback entry");
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(first.id()));
        // A different picture for the same owner still replaces the entry.
        images.slots.borrow_mut().get_mut("u1").unwrap().image = Some(second.clone());
        assert_eq!(images.visible_image_fb(&app.handle(), "card", "u1").map(|i| i.id()), Some(second.id()));
        assert_eq!(FALLBACK_WRITES.with(|c| c.get()), 2);
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(second.id()));
    }

    #[test]
    fn fallback_survives_url_change_until_route_change() {
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let first = cache.rgba(1, 1, vec![1u8; 4]);
        let second = cache.rgba(1, 1, vec![2u8; 4]);
        images.cache = Some(cache);
        // The owner shows url1 and its image becomes the last-good fallback.
        images.store_fallback("card", "u1", &first);
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(first.id()));
        // The URL changes: the fallback is keyed by owner base, so it still answers
        // while the new URL loads (no placeholder flash), then refreshes to the new art.
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(first.id()));
        images.store_fallback("card", "u2", &second);
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(second.id()));
        // An unknown owner has no fallback.
        assert!(images.fallback_for("other").is_none());
        // A route change clears every fallback.
        images.on_route_change();
        assert!(images.fallback_for("card").is_none());
    }

    #[test]
    fn fallback_cleared_by_stale_owner_sweep() {
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let img = cache.rgba(1, 1, vec![7u8; 4]);
        images.cache = Some(cache);
        images.begin_view(); // generation 1
        images.register_visible("gone|u1", "u1");
        images.store_fallback("gone", "u1", &img);
        assert!(images.fallback_for("gone").is_some());
        images.begin_view(); // generation 2: grace generation, owner still live
        assert!(images.fallback_for("gone").is_some());
        images.begin_view(); // generation 3: owner never built again, swept
        assert!(!images.is_visible_url("u1"));
        assert!(images.fallback_for("gone").is_none());
    }

    #[test]
    fn loaded_falls_back_to_prev_when_current_slot_has_no_image() {
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let prev = cache.rgba(1, 1, vec![10u8; 4]);
        images.cache = Some(cache);
        // A slot whose current decode failed/was evicted (image taken by the decode
        // sweep) still displays its previous decoded image for the same URL.
        images.slots.borrow_mut().insert(
            "u-prev".into(),
            ImageSlot { image: None, prev: Some(prev.clone()), used: 1, generation: 0, epoch: 0, retry_at: Some(rune::time::Instant::now()), retries: 1, priority: net::ImagePriority::Visible, token: 1 },
        );
        assert_eq!(images.loaded("u-prev").map(|i| i.id()), Some(prev.id()));
    }

    #[test]
    fn pending_image_never_replaces_last_good_fallback() {
        // Regression (Astra §5.2): a still-decoding replacement has `error() == None`
        // while painting nothing, so "no error" must not publish it over the
        // last-good image. The invalid-bytes handle below qualifies as unpublished
        // either way — still pending (`!is_ready`) or already failed (error/size) —
        // so this is deterministic without sleeps.
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let good = cache.rgba(1, 1, vec![3u8; 4]);
        let pending = cache.load_keyed([9; 32], std::sync::Arc::<[u8]>::from(vec![255u8, 254, 253]));
        images.cache = Some(cache);
        assert!(decoded_successfully(&good));
        assert!(!decoded_successfully(&pending));
        images.begin_view();
        images.register_visible("card|u1", "u1");
        images.store_fallback("card", "u1", &good);
        images.store_fallback("card", "u1", &pending);
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(good.id()));
        // The completion-side population is gated the same way.
        images.note_fallback_for_url("u1", &pending);
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(good.id()));
        // At slot level a pending current yields to the decoded `prev`, while with
        // no healthy fallback the pending handle is still returned as-is.
        assert_eq!(slot_display(&Some(pending.clone()), &Some(good.clone())).map(|i| i.id()), Some(good.id()));
        assert_eq!(slot_display(&Some(pending.clone()), &None).map(|i| i.id()), Some(pending.id()));
        assert_eq!(slot_display(&Some(good.clone()), &Some(pending)).map(|i| i.id()), Some(good.id()));
    }

    #[test]
    fn decode_ready_transition_is_reported_once_for_substituted_candidates() {
        // A candidate displayed over `prev` is not mounted, so poll must be told
        // (once) when it finishes decoding, or the old image stays up indefinitely.
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let good = cache.rgba(1, 1, vec![6u8; 4]);
        let other = cache.rgba(1, 1, vec![7u8; 4]);
        let pending = cache.load_keyed([7; 32], std::sync::Arc::<[u8]>::from(vec![255u8, 254, 253]));
        images.cache = Some(cache);
        images.slots.borrow_mut().insert(
            "u-ready".into(),
            ImageSlot { image: Some(good.clone()), prev: Some(other.clone()), used: 1, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 1 },
        );
        // Display substitutes `prev` over the pending candidate and watches it.
        images.slots.borrow_mut().insert(
            "u-pending".into(),
            ImageSlot { image: Some(pending.clone()), prev: Some(good.clone()), used: 1, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 1 },
        );
        assert_eq!(images.loaded("u-pending").map(|i| i.id()), Some(good.id()));
        // Deterministic: invalid bytes can never decode successfully, so `loaded`
        // always substitutes `prev` and (unconditionally, now) watches the candidate
        // whether its decode is still pending or has already failed.
        assert!(images.pending_candidates.borrow().keys().any(|k| k.url == "u-pending" && k.id == pending.id()));
        assert!(images.needs_decode_wake());
        // No transition is reported for it either way. (Whether the watch survives
        // this scan is timing-dependent — kept while pending, dropped once the
        // failure lands — so nothing is asserted about it; that was a flake here.)
        assert!(!images.take_decode_ready());
        // Drop the timing-dependent invalid-bytes watch before asserting the bounded
        // wake state on the decoded candidate below.
        assert!(!images.sync_watch(None, "u-pending", 1, None));
        // A watched candidate that has decoded is reported exactly once; its watch
        // stays until the consumer re-reads the slot (the `loaded` call below).
        assert!(images.sync_watch(None, "u-ready", 1, Some(good.id())));
        assert!(images.take_decode_ready());
        assert!(!images.take_decode_ready());
        assert!(!images.needs_decode_wake());
        assert!(images.pending_candidates.borrow().keys().any(|k| k.url == "u-ready" && k.id == good.id() && k.owner.is_none()));
        assert_eq!(images.loaded("u-ready").map(|i| i.id()), Some(good.id()));
        assert!(!images.pending_candidates.borrow().keys().any(|k| k.url == "u-ready"));
    }

    #[test]
    fn slot_view_watches_pending_over_prev_with_slot_token() {
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let good = cache.rgba(1, 1, vec![20u8; 4]);
        let pending = cache.load_keyed([6; 32], std::sync::Arc::<[u8]>::from(vec![255u8, 254, 253]));
        images.cache = Some(cache);
        let pending_slot = ImageSlot {
            image: Some(pending.clone()), prev: Some(good.clone()), used: 1, generation: 0, epoch: 0,
            retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 42,
        };
        assert_eq!(images.slot_view(None, "u-slot", &pending_slot, Some("owner")).map(|i| i.id()), Some(good.id()));
        assert!(images.pending_candidates.borrow().keys().any(|k|
            k.owner.as_deref() == Some("owner") && k.url == "u-slot" && k.token == 42 && k.id == pending.id()));
        // Once the same owner sees a healthy candidate, its watch is cleared.
        let healthy_slot = ImageSlot {
            image: Some(good.clone()), prev: Some(pending), used: 1, generation: 0, epoch: 0,
            retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 43,
        };
        assert_eq!(images.slot_view(None, "u-slot", &healthy_slot, Some("owner")).map(|i| i.id()), Some(good.id()));
        assert!(!images.pending_candidates.borrow().keys().any(|k| k.owner.as_deref() == Some("owner")));
    }

    #[test]
    fn decode_watches_are_scoped_by_consumer_and_token() {
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let good = cache.rgba(1, 1, vec![9u8; 4]);
        images.cache = Some(cache);
        images.slots.borrow_mut().insert(
            "u-shared".into(),
            ImageSlot { image: Some(good.clone()), prev: None, used: 1, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 7 },
        );
        // Repeated sync of the same pending watch is coalesced (no new wake needed).
        assert!(images.sync_watch(Some("owner-a"), "u-shared", 7, Some(good.id())));
        assert!(!images.sync_watch(Some("owner-a"), "u-shared", 7, Some(good.id())));
        // Another consumer sharing the same candidate image gets its own watch.
        assert!(images.sync_watch(Some("owner-b"), "u-shared", 7, Some(good.id())));
        assert_eq!(images.pending_candidates.borrow().len(), 2);
        // One poll reports the decoded transition once for both watches, but does not
        // consume/remove either watch globally.
        assert!(images.take_decode_ready());
        assert!(!images.take_decode_ready());
        assert!(images.pending_candidates.borrow().len() == 2);
        assert!(!images.needs_decode_wake());
        // Owner A re-reading its slot drops only its own watch; owner B's survives.
        assert!(!images.sync_watch(Some("owner-a"), "u-shared", 7, None));
        assert!(images.pending_candidates.borrow().keys().all(|k| k.owner.as_deref() == Some("owner-b")));
        // Rotating the slot token makes the remaining watch stale: dropped without
        // reporting a spurious decode transition for the replaced request.
        images.slots.borrow_mut().get_mut("u-shared").unwrap().token = 8;
        assert!(!images.take_decode_ready());
        assert!(images.pending_candidates.borrow().is_empty());
        // An owner changing URL drops its old-URL watch when its builder re-reads.
        assert!(images.sync_watch(Some("owner-c"), "u-old", 8, Some(good.id())));
        assert!(images.sync_watch(Some("owner-c"), "u-new", 8, Some(good.id())));
        assert!(images.pending_candidates.borrow().keys().all(|k| k.url == "u-new"));
        // A URL change that creates a new slot clears the owner's old watch even
        // though no new candidate watch is armed yet.
        assert!(images.sync_watch(Some("owner-d"), "u-old", 9, Some(good.id())));
        assert!(!images.sync_watch(Some("owner-d"), "u-new", 10, None));
        assert!(!images.pending_candidates.borrow().keys().any(|k| k.owner.as_deref() == Some("owner-d")));
    }

    #[test]
    fn pending_decode_watch_has_bounded_wake_and_follows_visible_owner() {
        assert_eq!(pending_decode_wake(false), None);
        let d = pending_decode_wake(true).expect("pending watch arms a wake");
        assert_eq!(d, PENDING_DECODE_WAKE);
        assert!(!d.is_zero() && d <= std::time::Duration::from_millis(250));
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let img = cache.rgba(1, 1, vec![11u8; 4]);
        let img2 = cache.rgba(1, 1, vec![12u8; 4]);
        images.cache = Some(cache);
        images.begin_view(); // generation 1
        images.register_visible("card|u1", "u1");
        assert!(images.sync_watch(Some("card"), "u1", 1, Some(img.id())));
        images.begin_view(); // generation 2: grace generation, owner still live
        assert_eq!(images.pending_candidates.borrow().len(), 1);
        images.begin_view(); // generation 3: owner never built again, swept with its watch
        assert!(images.pending_candidates.borrow().is_empty());
        // A watch armed before its owner has registered visible gets one grace
        // generation too, then is swept if the consumer never registered/built.
        images.begin_view(); // generation 4
        assert!(images.sync_watch(Some("orphan"), "u-orphan", 2, Some(img2.id())));
        images.begin_view(); // generation 5: grace
        assert_eq!(images.pending_candidates.borrow().len(), 1);
        images.begin_view(); // generation 6: swept
        assert!(images.pending_candidates.borrow().is_empty());
    }

    #[test]
    fn completion_arms_watch_for_visible_fallback_owner_without_builder() {
        // A retained consumer does not build after the image completion; the
        // completion callback still arms its watch so decode-ready marks poll changed.
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let good = cache.rgba(1, 1, vec![13u8; 4]);
        let pending = cache.load_keyed([13; 32], std::sync::Arc::<[u8]>::from(vec![255u8, 254, 253]));
        images.cache = Some(cache);
        images.begin_view();
        images.register_visible("card|u1", "u1");
        images.store_fallback("card", "u1", &good);
        images.arm_completion_watches(None, "u1", 77, pending.id(), None);
        assert!(images.pending_candidates.borrow().keys().any(|k|
            k.owner.as_deref() == Some("card") && k.url == "u1" && k.token == 77 && k.id == pending.id()));
        assert!(images.needs_decode_wake());
    }

    #[test]
    fn stale_completion_cannot_overwrite_newer_url_fallback() {
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let first = cache.rgba(1, 1, vec![21u8; 4]);
        let second = cache.rgba(1, 1, vec![22u8; 4]);
        let second_refresh = cache.rgba(1, 1, vec![23u8; 4]);
        images.cache = Some(cache);
        images.begin_view(); // generation 1
        images.register_visible("card|u1", "u1");
        images.store_fallback("card", "u1", &first);
        images.begin_view(); // generation 2
        images.register_visible("card|u2", "u2");
        images.store_fallback("card", "u2", &second);
        // Old B|u1 entry is still in its grace window, but its late completion
        // must not overwrite the newer u2 fallback.
        images.note_fallback_for_url("u1", &first);
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(second.id()));
        // A completion for the current visible URL still refreshes it.
        images.note_fallback_for_url("u2", &second_refresh);
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(second_refresh.id()));
    }

    #[test]
    fn stale_completion_does_not_arm_or_steal_newer_watch() {
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let first = cache.rgba(1, 1, vec![24u8; 4]);
        let second = cache.rgba(1, 1, vec![25u8; 4]);
        let refresh = cache.rgba(1, 1, vec![26u8; 4]);
        let candidate = cache.rgba(1, 1, vec![27u8; 4]);
        images.cache = Some(cache);
        images.begin_view(); // generation 1
        images.register_visible("card|u1", "u1");
        images.store_fallback("card", "u1", &first);
        images.begin_view(); // generation 2
        images.register_visible("card|u2", "u2");
        images.store_fallback("card", "u2", &second);
        // The active watch for the newer URL must survive a stale U1 completion.
        assert!(images.sync_watch(Some("card"), "u2", 88, Some(candidate.id())));
        images.arm_completion_watches(None, "u1", 77, candidate.id(), None);
        assert!(!images.pending_candidates.borrow().keys().any(|k| k.url == "u1"));
        assert!(images.pending_candidates.borrow().keys().any(|k|
            k.owner.as_deref() == Some("card") && k.url == "u2" && k.token == 88));
        images.note_fallback_for_url("u1", &refresh);
        assert_eq!(images.fallback_for("card").map(|i| i.id()), Some(second.id()));
    }

    #[test]
    fn ambiguous_visible_urls_skip_completion_arming() {
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let old = cache.rgba(1, 1, vec![28u8; 4]);
        let candidate = cache.rgba(1, 1, vec![29u8; 4]);
        images.cache = Some(cache);
        images.begin_view(); // one generation: same-base visible URLs tie
        images.register_visible("card|u1", "u1");
        images.register_visible("card|u2", "u2");
        images.store_fallback("card", "u2", &old);
        images.arm_completion_watches(None, "u1", 79, candidate.id(), None);
        assert!(images.pending_candidates.borrow().is_empty());
    }

    #[test]
    fn expired_pending_watch_stops_waking_poll() {
        let mut images = Images::blank();
        let key = PendingWatchKey { owner: None, url: "u-stalled".into(), token: 1, id: [3; 32] };
        let mut watch = PendingWatch::new(0);
        watch.armed_at = rune::time::Instant::now() - PENDING_WATCH_MAX_AGE - std::time::Duration::from_millis(1);
        images.pending_candidates.borrow_mut().insert(key, watch);
        assert!(!images.needs_decode_wake());
        assert!(!images.take_decode_ready());
        assert!(images.pending_candidates.borrow().is_empty());
    }

    #[test]
    fn decode_ready_at_or_after_watch_expiry_is_still_reported() {
        let mut images = Images::blank();
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let ready = cache.rgba(1, 1, vec![30u8; 4]);
        let key = PendingWatchKey { owner: None, url: "u-ready".into(), token: 1, id: ready.id() };
        let mut watch = PendingWatch::new(0);
        watch.armed_at = rune::time::Instant::now() - PENDING_WATCH_MAX_AGE - std::time::Duration::from_millis(1);
        images.pending_candidates.borrow_mut().insert(key, watch);
        images.slots.borrow_mut().insert(
            "u-ready".into(),
            ImageSlot { image: Some(ready), prev: None, used: 1, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 1 },
        );
        assert!(!images.needs_decode_wake());
        assert!(images.take_decode_ready());
        assert!(!images.take_decode_ready());
        assert!(images.pending_candidates.borrow().values().any(|w| w.reported));
    }

    #[test]
    fn refused_decode_retry_keeps_longer_backoff() {
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let good = cache.rgba(1, 1, vec![31u8; 4]);
        let now = rune::time::Instant::now();
        let mut slot = ImageSlot {
            image: None, prev: Some(good.clone()), used: 1, generation: 0, epoch: 0,
            retry_at: Some(now), retries: 1,
            priority: net::ImagePriority::Speculative, token: 5,
        };
        // A refused decode-failure retry keeps the decode backoff (20 s at attempt 2),
        // not queue_retry_delay (1 s), and keeps the last-good prev.
        defer_refused_retry(&mut slot, 2, true, now);
        assert_eq!(slot.retry_at, Some(now + decode_retry_delay(2)));
        assert_eq!(slot.retries, 2);
        assert_eq!(slot.prev.as_ref().map(|i| i.id()), Some(good.id()));
        assert_eq!(refused_retry_delay(true, 2), decode_retry_delay(2));
        assert!(refused_retry_delay(true, 2) > queue_retry_delay(2));
        // An ordinary queue retry still uses the queue backoff.
        defer_refused_retry(&mut slot, 2, false, now);
        assert_eq!(slot.retry_at, Some(now + queue_retry_delay(2)));
        assert_eq!(slot.retries, 2);
    }

    #[test]
    fn retry_in_place_preserves_last_good_prev() {
        // Regression (Astra §5.3): a due retry used to remove the whole slot,
        // discarding `prev`. Reissuing in place keeps the last-good image.
        let cache = ImageCache::new(std::sync::Arc::new(|| {}));
        let good = cache.rgba(1, 1, vec![4u8; 4]);
        let newer = cache.rgba(1, 1, vec![5u8; 4]);
        let pending = cache.load_keyed([8; 32], std::sync::Arc::<[u8]>::from(vec![255u8, 254, 253]));
        let mk = |image: Option<Image>| ImageSlot {
            image, prev: Some(good.clone()), used: 1, generation: 0, epoch: 0,
            retry_at: Some(rune::time::Instant::now()), retries: 1,
            priority: net::ImagePriority::Visible, token: 1,
        };
        // A decoded current becomes `prev`; a weaker ask never downgrades priority.
        let mut slot = mk(Some(newer.clone()));
        let prio = retry_slot_in_place(&mut slot, 99, 2, net::ImagePriority::Speculative, 7, 3);
        assert_eq!(prio, net::ImagePriority::Visible);
        assert_eq!(slot.prev.as_ref().map(|i| i.id()), Some(newer.id()));
        assert!(slot.image.is_none());
        assert_eq!((slot.token, slot.retries, slot.generation, slot.epoch), (99, 2, 7, 3));
        assert!(slot.retry_at.is_none());
        assert_eq!(slot_display(&slot.image, &slot.prev).map(|i| i.id()), Some(newer.id()));
        // A pending/errored current is dropped with `prev` untouched, and a
        // stronger ask upgrades the slot.
        let mut slot = mk(Some(pending));
        let prio = retry_slot_in_place(&mut slot, 100, 2, net::ImagePriority::Focused, 7, 3);
        assert_eq!(prio, net::ImagePriority::Focused);
        assert_eq!(slot.prev.as_ref().map(|i| i.id()), Some(good.id()));
        assert!(slot.image.is_none());
        assert_eq!(slot_display(&slot.image, &slot.prev).map(|i| i.id()), Some(good.id()));
        // No current at all (the decode sweep already took it): `prev` still kept.
        let mut slot = mk(None);
        retry_slot_in_place(&mut slot, 101, 2, net::ImagePriority::Visible, 7, 3);
        assert_eq!(slot.prev.as_ref().map(|i| i.id()), Some(good.id()));
        assert_eq!(slot_display(&slot.image, &slot.prev).map(|i| i.id()), Some(good.id()));
    }

    #[test]
    fn arrow_gate_uses_event_instants_not_poll_clock() {
        // `rune::time::Instant` is `std::time::Instant` off wasm, so plain instants do.
        let t0 = rune::time::Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        // Fresh taps: first always accepted; <80 ms after the last accepted move dropped;
        // >=80 ms accepted — even when both events are handled in one delayed frame, their
        // arrival instants differ (the regression this gate fix addresses).
        assert!(State::arrow_accepts(false, at(0), None, None, 0));
        assert!(!State::arrow_accepts(false, at(79), Some(at(0)), None, 0));
        assert!(State::arrow_accepts(false, at(80), Some(at(0)), None, 0));
        assert!(State::arrow_accepts(false, at(500), Some(at(0)), None, 0));
        // The tap floor does not gate repeats: the ramp does (0.16s easing to 0.06s).
        assert!(State::arrow_accepts(true, at(10), Some(at(0)), None, 0));
        assert!(!State::arrow_accepts(true, at(159), Some(at(0)), Some(at(0)), 0));
        assert!(State::arrow_accepts(true, at(160), Some(at(0)), Some(at(0)), 0));
        // After 5 accepted repeats the interval is 0.16 - 5*0.02 = 0.06s.
        assert!(!State::arrow_accepts(true, at(59), Some(at(0)), Some(at(0)), 5));
        assert!(State::arrow_accepts(true, at(60), Some(at(0)), Some(at(0)), 5));
        assert!(State::arrow_accepts(true, at(1060), Some(at(0)), Some(at(0)), 12));
    }

    #[test]
    fn stage_ticks_up_hold_only_for_stage_c_fixture() {
        // The frozen-poll diagnostic thaw is stage-C-only: every other frozen stage
        // (and stock `h`, whose poll is never frozen) must not tick through it.
        assert!(stage_ticks_up_hold('c'));
        for s in ['a', 'b', 'd', 'e', 'f', 'g', 'h'] {
            assert!(!stage_ticks_up_hold(s), "stage {s}");
        }
    }

    #[test]
    fn diag_ext_gate_and_fixture_counts() {
        // Opt-in is stage-C-only and exactly `=1` (trimmed); anything else is off.
        assert!(diag_ext_applies('c', Some("1")));
        assert!(diag_ext_applies('c', Some(" 1 ")));
        for (st, raw) in [('d', Some("1")), ('f', Some("1")), ('h', Some("1")), ('c', Some("0")), ('c', Some("true")), ('c', Some("")), ('c', None)] {
            assert!(!diag_ext_applies(st, raw), "stage {st} raw {raw:?}");
        }
        // Default fixture unchanged: 8/12/12. Extended adds only the 20-card shelf.
        let plain = synthetic_home(false, false, false);
        assert_eq!(plain.shelves.iter().map(|sh| sh.items.len()).collect::<Vec<_>>(), vec![8, 12, 12]);
        let ext = synthetic_home(false, false, true);
        assert_eq!(ext.shelves.iter().map(|sh| sh.items.len()).collect::<Vec<_>>(), vec![8, 12, 12, 20]);
        assert_eq!(ext.shelves[3].id, "diag-long");
        // Inert watching: 14 entries, first cards mirrored, no playable item attached.
        let watching = diag_ext_watching(&ext.all, 14);
        assert_eq!(watching.len(), 14);
        assert_eq!(watching[0].card.key, ext.all[0].key);
        assert_eq!(watching[13].card.key, ext.all[13].key);
        assert!(watching.iter().all(|w| w.play.is_none() && !w.card.show));
        assert_eq!(diag_ext_watching(&ext.all[..3], 14).len(), 3);
    }

    #[test]
    fn up_hold_poll_step_jumps_once_at_threshold_and_latches() {
        let tracking = TvUpHold::Tracking { started: 10.0 };
        // Before the threshold: still tracking, no action (poll re-wakes at it).
        assert_eq!(up_hold_poll_step(tracking, 10.44, false, false), (tracking, UpHoldAction::None));
        // At/after 450 ms: exactly one jump, latched.
        assert_eq!(up_hold_poll_step(tracking, 10.45, false, false), (TvUpHold::Jumped, UpHoldAction::Jump));
        assert_eq!(up_hold_poll_step(tracking, 99.0, false, false), (TvUpHold::Jumped, UpHoldAction::Jump));
        // The latch holds (still swallowing repeats) until release/cancel — including
        // across focus landings, which poll no longer uses to clear it.
        assert_eq!(up_hold_poll_step(TvUpHold::Jumped, 99.0, false, false), (TvUpHold::Jumped, UpHoldAction::None));
        assert_eq!(up_hold_poll_step(TvUpHold::Jumped, 99.0, false, true), (TvUpHold::Jumped, UpHoldAction::None));
        // Blocked (player/modal/title route) cancels either live state; idle is inert.
        assert_eq!(up_hold_poll_step(tracking, 99.0, true, false), (TvUpHold::Idle, UpHoldAction::Cancel));
        assert_eq!(up_hold_poll_step(TvUpHold::Jumped, 99.0, true, false), (TvUpHold::Idle, UpHoldAction::Cancel));
        assert_eq!(up_hold_poll_step(TvUpHold::Idle, 99.0, false, false), (TvUpHold::Idle, UpHoldAction::None));
        // An ordinary first step that already landed on the route's own nav stop
        // cancels the pending jump: focus is home and the page is already at top.
        assert_eq!(up_hold_poll_step(tracking, 99.0, false, true), (TvUpHold::Idle, UpHoldAction::Cancel));
        // R3-15: a first step landing on a *different* nav stop (Settings Up from
        // its first stop → Library tab) is not at_target: tracking continues and
        // the threshold jump still focuses the current route's nav-settings.
        assert_eq!(up_hold_poll_step(tracking, 10.2, false, false), (tracking, UpHoldAction::None));
        assert_eq!(up_hold_poll_step(tracking, 10.45, false, false), (TvUpHold::Jumped, UpHoldAction::Jump));
    }

    #[test]
    fn up_hold_release_completes_exactly_one_step() {
        // The arming keydown bypassed the floor and already stepped exactly once;
        // its release (and a post-jump release) is swallowed — never synthesized.
        assert_eq!(
            up_hold_on_release(TvUpHold::Tracking { started: 0.0 }),
            (TvUpHold::Idle, UpHoldRelease::Swallow)
        );
        assert_eq!(up_hold_on_release(TvUpHold::Jumped), (TvUpHold::Idle, UpHoldRelease::Swallow));
        // Never armed (blocked route/player/modal): release untouched.
        assert_eq!(up_hold_on_release(TvUpHold::Idle), (TvUpHold::Idle, UpHoldRelease::Passthrough));
        // Leaving the gesture by any path returns to Idle: a repeated key-up is inert.
        let (state, _) = up_hold_on_release(TvUpHold::Jumped);
        assert_eq!(up_hold_on_release(state), (TvUpHold::Idle, UpHoldRelease::Passthrough));
    }

    #[test]
    fn up_fresh_bypass_only_for_arming_keydown() {
        // Interleavings: only an idle, fresh, unblocked, below-top-stop keydown
        // bypasses the tap floor (and arms). Repeats in flight swallow earlier and
        // never reach here; blocked/top-stop fresh Ups keep the normal gate.
        assert!(up_fresh_bypasses_gate(TvUpHold::Idle, false, false, false));
        assert!(!up_fresh_bypasses_gate(TvUpHold::Idle, true, false, false));
        assert!(!up_fresh_bypasses_gate(TvUpHold::Idle, false, true, false));
        assert!(!up_fresh_bypasses_gate(TvUpHold::Idle, false, false, true));
        assert!(!up_fresh_bypasses_gate(TvUpHold::Tracking { started: 0.0 }, false, false, false));
        assert!(!up_fresh_bypasses_gate(TvUpHold::Jumped, false, false, false));
    }

    #[test]
    fn player_focus_keeps_controls_only_for_transport_stops() {
        for key in ["pause", "rewind", "forward", "seek", "volume-slider", "speed", "sleep", "player-back", "player-devices", "player-room", "player-sources", "player-streams", "player-on-now", "player-episodes", "player-tracks", "player-pip", "quality", "retry-playback", "stream-info", "player-more", "player-aspect", "player-fullscreen", "away-smaller", "away-save"] {
            assert!(player_focus_keeps_controls(Some(key)), "{key}");
        }
        // The skip pill works over hidden controls by design; nav/page keys are not
        // transport stops; no focus keeps nothing.
        for key in ["skip", "nav-0", "nav-settings", "hero-0", "seek-dot", "transport", "player-bottom"] {
            assert!(!player_focus_keeps_controls(Some(key)), "{key}");
        }
        assert!(!player_focus_keeps_controls(None));
    }

    #[test]
    fn title_entry_upgrade_only_untouched_recent_entry_stop_focus() {
        // Happy path (TV stop): data landed, still on Back, untouched, inside window.
        assert!(title_entry_upgrade(Some(10.0), false, Some("title-back"), "title-back", true, 10.5));
        assert!(title_entry_upgrade(Some(10.0), false, Some("title-back"), "title-back", true, 15.0));
        // Desktop stop (sidebar dest row): same rule against its own stop key.
        assert!(title_entry_upgrade(Some(10.0), false, Some("nav-1"), "nav-1", true, 11.0));
        assert!(!title_entry_upgrade(Some(10.0), false, Some("title-back"), "nav-1", true, 11.0));
        // Data not landed yet (stage-C fixture forever): stay on the entry stop.
        assert!(!title_entry_upgrade(Some(10.0), false, Some("title-back"), "title-back", false, 11.0));
        // Any interaction since entry: never steal focus.
        assert!(!title_entry_upgrade(Some(10.0), true, Some("title-back"), "title-back", true, 11.0));
        // Focus already moved (by user or runtime): never steal or re-ask.
        assert!(!title_entry_upgrade(Some(10.0), false, Some("play"), "title-back", true, 11.0));
        assert!(!title_entry_upgrade(Some(10.0), false, None, "title-back", true, 11.0));
        // Expired (or backwards clock): no upgrade.
        assert!(!title_entry_upgrade(Some(10.0), false, Some("title-back"), "title-back", true, 15.001));
        assert!(!title_entry_upgrade(Some(10.0), false, Some("title-back"), "title-back", true, 9.0));
        // No entry recorded: inert.
        assert!(!title_entry_upgrade(None, false, Some("title-back"), "title-back", true, 11.0));
    }

    #[test]
    fn up_hold_swallows_only_tracked_or_jumped_repeats() {
        assert!(up_hold_swallows(TvUpHold::Tracking { started: 0.0 }));
        assert!(up_hold_swallows(TvUpHold::Jumped));
        assert!(!up_hold_swallows(TvUpHold::Idle));
    }

    #[test]
    fn up_flag_fresh_bounds_queued_up_intents() {
        // Fresh inside the grace window (inclusive), stale outside it, and a
        // backwards clock reading never counts as fresh.
        assert!(up_flag_fresh(10.0, 10.0));
        assert!(up_flag_fresh(10.0, 10.999));
        assert!(up_flag_fresh(10.0, 11.0));
        assert!(!up_flag_fresh(10.0, 11.001));
        assert!(!up_flag_fresh(10.0, 99.0));
        assert!(!up_flag_fresh(10.0, 9.0));
    }

    #[test]
    fn up_crossing_top_covers_only_hook_blind_crossings() {
        // Top stops: every nav stop and the title Back button; nothing else.
        for key in ["nav-0", "nav-4", "nav-search", "nav-downloads", "nav-settings", "title-back"] {
            assert!(up_at_top_stop(Some(key)), "{key}");
        }
        for key in ["nav-", "nav-x", "nav-sounds", "nav-search-close", "card-1", "play"] {
            assert!(!up_at_top_stop(Some(key)), "{key}");
        }
        assert!(!up_at_top_stop(None));
        // Title page: an accepted Up landing on Back scrolls the page itself (the
        // ui.rs hook only instant-scrolls for nav stops); already at Back never re-scrolls.
        assert_eq!(up_crossing_top(Some("ep-3"), Some("title-back"), true, None), Some("page"));
        assert_eq!(up_crossing_top(Some("title-back"), Some("title-back"), true, None), None);
        // Live (hook-skipped): nav landings scroll the guide grid's rows or the
        // home/search page; browse nav landings are the hook's, never lib's.
        assert_eq!(up_crossing_top(Some("ch-1"), Some("nav-3"), true, Some("live-grid")), Some("live-grid"));
        assert_eq!(up_crossing_top(Some("ch-1"), Some("nav-3"), true, Some("page")), Some("page"));
        assert_eq!(up_crossing_top(Some("card-1"), Some("nav-1"), true, None), None);
        // No accepted Up in flight (programmatic landings): never scrolls.
        assert_eq!(up_crossing_top(Some("ep-3"), Some("title-back"), false, None), None);
        assert_eq!(up_crossing_top(Some("ch-1"), Some("nav-3"), false, Some("live-grid")), None);
        // Top-stop→top-stop hops and content→content steps are not crossings.
        assert_eq!(up_crossing_top(Some("nav-0"), Some("nav-1"), true, Some("page")), None);
        assert_eq!(up_crossing_top(Some("ep-3"), Some("ep-2"), true, None), None);
    }

    #[test]
    fn hold_progress_angle_clamps_to_one_turn() {
        assert_eq!(hold_progress_angle(0.0), 0.0);
        assert!((hold_progress_angle(0.5) - std::f32::consts::PI).abs() < 1e-6);
        assert!((hold_progress_angle(1.0) - std::f32::consts::TAU).abs() < 1e-6);
        assert_eq!(hold_progress_angle(2.0), hold_progress_angle(1.0));
        assert_eq!(hold_progress_angle(-1.0), 0.0);
        assert_eq!(hold_progress_angle(f32::NAN), 0.0);
        assert_eq!(hold_progress_angle(f32::INFINITY), hold_progress_angle(1.0));
    }

    #[test]
    fn preload_order_puts_current_route_first() {
        // Startup route is Home (no compact home): the library (personal) leads.
        assert_eq!(preload_order(None), [None, Some(0), Some(1)]);
        assert_eq!(preload_order(Some(0)), [Some(0), None, Some(1)]);
        assert_eq!(preload_order(Some(1)), [Some(1), None, Some(0)]);
    }

    #[test]
    fn a_live_library_equal_to_the_saved_one_does_not_relist() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let saved = Library {
            watching: vec![Watching { key: "w1".into(), ..Default::default() }],
            owned: vec![Card { key: "m1".into(), title: "Film".into(), ..Default::default() }],
            watchlist: vec![Card { key: "m2".into(), title: "Later".into(), ..Default::default() }],
            cached: true,
        };
        s.library_came(saved.clone());
        let rev = s.listing_rev;
        let mut live = saved;
        live.cached = false;
        s.library_came(live);
        assert_eq!(s.listing_rev, rev, "same library: no listing revision bump");
        assert!(!s.library.as_ref().unwrap().cached, "the live cached flag is kept");
        let mut changed = s.library.as_ref().unwrap().clone();
        changed.watchlist.push(Card { key: "m3".into(), title: "New".into(), ..Default::default() });
        s.library_came(changed);
        assert_eq!(s.listing_rev, rev + 1, "a changed library still relists");
        // A library whose watching rows differ from the state's still takes the normal path.
        s.watching.clear();
        let (rev, same) = (s.listing_rev, s.library.as_ref().unwrap().clone());
        s.library_came(same);
        assert_eq!(s.listing_rev, rev + 1);
        assert_eq!(s.watching.len(), 1);
    }

    #[test]
    #[cfg(engine)]
    fn stream_info_asks_for_an_addon_streams_torrent_figures_only_for_torrent_keys() {
        let add = "add|someaddon|movie:77|0.abc.def";
        let tor = "tor|movie:77|0123456789abcdef0123456789abcdef01234567";
        assert!(torrent_stats_due(true, add, false, 2.0), "an add-on stream may have fallen back to a torrent");
        assert!(torrent_stats_due(true, tor, false, 2.0));
        for key in ["movie|one|abc", "own:plex-1", "live|one|1", ""] {
            assert!(!torrent_stats_due(true, key, false, 2.0), "{key} is not asked about as a torrent");
        }
        assert!(!torrent_stats_due(true, add, false, 0.5), "at most once a second");
        assert!(!torrent_stats_due(true, add, true, 2.0), "one ask at a time");
        assert!(!torrent_stats_due(false, add, false, 2.0), "only while Stream info is open");
    }

    #[test]
    fn closing_stream_info_forgets_a_torrents_figures_before_the_next_sample() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.dest = Dest::Settings;
        s.asked.at = f64::MAX;
        s.server_due = f64::MAX;
        s.play(Playing { media_key: "tor|movie:1|0123456789abcdef0123456789abcdef01234567".into(), title: "Film".into(), ..Default::default() }, vec![]);
        let p = s.play.as_mut().expect("the player opened");
        p.stream.bitrate = 1_000_000.0;
        p.stream.download = 8_000_000.0;
        p.stream.torrent = Some(TorrentStats { found: true, speed: Some(1_000_000.0), ..Default::default() });
        p.stats_open = false;
        let mut rt = rune::Runtime::new(s, ui::view, (960.0, 540.0), rune::Env::new(true, 2.0));
        rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); });
        let st = &rt.state.play.as_ref().expect("still playing").stream;
        assert!(st.torrent.is_none(), "closed Stream info no longer keeps a torrent's figures for the next sample");
    }

    #[test]
    fn an_emails_open_button_leads_to_signing_in_only_where_nobody_is() {
        for link in ["https://a.b/open", "https://a.b/open?utm=1", "https://a.b/open#x"] { assert!(just_opens(link), "{link}"); }
        for link in ["https://a.b/open/123456", "https://a.b/", "https://open", "https://a.b/panel/open", "https://a.b/opens", "open"] { assert!(!just_opens(link), "{link}"); }
        let runtime = |welcomed, account: Option<&str>| {
            let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), ui::view));
            let mut s = first_state(app.handle(), prefs::Prefs { welcomed, ..Default::default() }, None, true, true);
            s.account = account.map(|a| Account { account: a.into(), ..Default::default() });
            rune::Runtime::new(s, ui::view, (900.0, 700.0), rune::Env::new(true, 1.0))
        };
        let open = "https://a.b/open";
        // Never set up, and signed out since.
        for welcomed in [false, true] {
            let mut rt = runtime(welcomed, Some("standalone"));
            rt.update(|s, tx| { s.accept_open_url(open, tx); assert!(s.show_sign_in && s.pending_open_url.is_none()); });
        }
        let mut rt = runtime(true, Some("signed_in"));
        rt.update(|s, tx| {
            s.select(Dest::Library, tx);
            s.accept_open_url(open, tx);
            assert!(!s.show_sign_in && s.dest == Dest::Library, "it is only brought forward");
        });
        // Cold: it waits until the app knows whether it's in an account.
        let mut rt = runtime(true, None);
        rt.update(|s, tx| {
            s.accept_open_url(open, tx);
            assert!(!s.show_sign_in && s.pending_open_url.is_some());
            s.account = Some(Account { account: "standalone".into(), ..Default::default() });
            s.consume_pending_open_url(tx);
            assert!(s.show_sign_in);
            // A code from an email has no place here.
            s.show_sign_in = false;
            s.accept_open_url("https://a.b/open/123456", tx);
            assert!(!s.show_sign_in && s.pending_open_url.is_none());
        });
    }

    #[test]
    fn header_opacity_target_dims_tv_bar_on_scroll_and_restores_when_engaged() {
        // At (or above) the top the TV bar is fully opaque, scrolled or not.
        assert_eq!(header_opacity_target(0.0, false), 1.0);
        assert_eq!(header_opacity_target(-20.0, false), 1.0);
        // Fully scrolled it settles at the 0.55 floor and stays there.
        assert_eq!(header_opacity_target(96.0, false), 0.55);
        assert_eq!(header_opacity_target(10_000.0, false), 0.55);
        // Midway (48pt = t 0.5, smoothstep 0.5) it is halfway down the dim range.
        assert!((header_opacity_target(48.0, false) - 0.775).abs() < 1e-6);
        // Engaged (search/menu/nav focus, per the caller) always restores to 1.0.
        assert_eq!(header_opacity_target(10_000.0, true), 1.0);
        assert_eq!(header_opacity_target(48.0, true), 1.0);
    }

    #[test]
    fn phone_header_never_dims_and_desktop_fades_only_its_title() {
        // Phone/touch keeps both header Lives at 1.0 at any scroll so header rows are
        // never opacity-isolated (desktop header row is also always 1.0).
        assert_eq!(desktop_header_targets(false, true, 0.0, false), (1.0, 1.0));
        assert_eq!(desktop_header_targets(false, true, 48.0, false), (1.0, 1.0));
        assert_eq!(desktop_header_targets(false, true, 10_000.0, false), (1.0, 1.0));
        // TV keeps both desktop-header Lives at 1.0 (it drives tv_bar_opacity).
        assert_eq!(desktop_header_targets(true, false, 10_000.0, false), (1.0, 1.0));
        // Desktop browse keeps the row at 1.0 and fades only the title to exact 0.
        assert_eq!(desktop_header_targets(false, false, 0.0, false), (1.0, 1.0));
        assert_eq!(desktop_header_targets(false, false, 48.0, false), (0.775, 0.5));
        assert_eq!(desktop_header_targets(false, false, 10_000.0, false), (0.55, 0.0));
        // Typing in the search box keeps it bright.
        assert_eq!(desktop_header_targets(false, false, 10_000.0, true), (1.0, 0.0));
    }

    #[test]
    fn desktop_header_title_fades_fully_on_scroll() {
        assert_eq!(desktop_header_title_opacity_target(0.0), 1.0);
        assert_eq!(desktop_header_title_opacity_target(-20.0), 1.0);
        assert!((desktop_header_title_opacity_target(48.0) - 0.5).abs() < 1e-6);
        // The tail snaps to exact 0 (not a tiny nonzero focusable opacity).
        assert_eq!(desktop_header_title_opacity_target(95.0), 0.0);
        assert_eq!(desktop_header_title_opacity_target(96.0), 0.0);
        assert_eq!(desktop_header_title_opacity_target(10_000.0), 0.0);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_encoded_key_is_matched_without_encoding_it_again() {
        let _ = take_key_encodes();
        for key in ["", "movie|tmdb|1", "a b/c?d&e=f", "own:big", "café"] {
            let e = enc(key);
            assert!(is_encoded(key, &e), "{key} encoded as {e}");
            assert!(!is_encoded(key, "x"), "{key} matched nonsense");
        }
        assert!(is_encoded("|", "%7C") && !is_encoded("|", "%7c"), "uppercase hex as enc writes it");
        assert!(take_key_encodes() > 0, "enc is counted");
    }

    #[test]
    #[cfg(not(engine))]
    fn refusing_a_stream_does_not_encode_its_key_every_poll() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        for key in ["movie|tmdb|1", "live|p|1"] {
            s.play(Playing { media_key: key.into(), title: "Film".into(), ..Default::default() }, vec![]);
            let p = s.play.as_ref().unwrap();
            let _ = take_key_encodes();
            for _ in 0..20 { assert_eq!(p.refused(), None); }
            assert_eq!(take_key_encodes(), 0, "{key}: refusing encoded its key every poll");
        }
    }

    #[test]
    fn unchanged_focus_and_artwork_are_not_copied_every_poll() {
        let mut copies = 0;
        for _ in 0..60 {
            assert!(changed_copy(Some("hero-0"), Some("hero-0"), |s| { copies += 1; s.to_owned() }).is_none());
            assert!(changed_copy(None::<&str>, None::<&str>, |s| { copies += 1; s.to_owned() }).is_none());
        }
        assert_eq!(copies, 0, "same focus and artwork were copied");
        assert_eq!(changed_copy(Some("hero-0"), Some("hero-1"), |s| { copies += 1; s.to_owned() }).flatten().as_deref(), Some("hero-1"));
        assert_eq!(copies, 1, "a changed Some value is copied once");
        assert_eq!(changed_copy(Some("hero-0"), None, |s| { copies += 1; s.to_owned() }), Some(None::<String>));
        assert_eq!(copies, 1, "clearing to None allocates no String");
        assert_eq!(changed_copy(None, Some("hero-0"), |s| { copies += 1; s.to_owned() }).flatten().as_deref(), Some("hero-0"));
        assert_eq!(copies, 2, "an appearing Some value is copied once");
    }

    #[test]
    fn polling_with_no_player_copies_no_settings() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.dest = Dest::Settings;
        s.asked.at = f64::MAX;
        s.server_due = f64::MAX;
        let mut rt = rune::Runtime::new(s, ui::view, (960.0, 540.0), rune::Env::new(true, 2.0));
        let tick = |rt: &mut rune::Runtime<State>| { rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); }); rt.frame(1.0 / 60.0); };
        tick(&mut rt);
        assert!(rt.state.clock > 0.0, "polled");
        let copies = rt.state.prefs.clone_watch.handle();
        copies.store(0, std::sync::atomic::Ordering::Relaxed);
        for _ in 0..30 { tick(&mut rt); }
        assert_eq!(copies.load(std::sync::atomic::Ordering::Relaxed), 0, "polling without a player copied the settings");
    }

    fn two_stops(_: &State, _: &mut rune::Cx<State>) -> rune::El {
        rune::col()
            .child(rune::el().key("one").w(100.0).h(40.0).focusable(true))
            .child(rune::el().key("two").w(100.0).h(40.0).focusable(true))
    }

    /// Polls through `poll_inner` with focus and artwork changing: copies are counted at the polling path itself.
    #[test]
    fn polling_copies_focus_and_artwork_only_when_they_change() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), two_stops));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, background: 1, background_chosen: true, ..Default::default() }, None, true, true);
        s.dest = Dest::Movies;
        s.account = Some(Account { account: "standalone".into(), ..Default::default() });
        s.account_at = 0.0;
        s.server_due = f64::MAX;
        s.asked.at = f64::MAX;
        s.playlists = Some(Vec::new());
        s.library = Some(Library::default());
        s.homes[0] = Some(Home { featured: vec![Card { key: "movie:1".into(), title: "One".into(), poster: Some("/first.jpg".into()), ..Default::default() }], catalogue_ready: true, ..Default::default() });
        s.accents.insert("/first.jpg".into(), [0.5; 3]);
        s.accents.insert("/second.jpg".into(), [0.4; 3]);
        s.waves_visible = true;
        let mut rt = rune::Runtime::new(s, two_stops, (960.0, 540.0), rune::Env::new(true, 2.0));
        let tick = |rt: &mut rune::Runtime<State>| { rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); }); rt.frame(1.0 / 60.0); };
        rt.update(|_, tx| tx.focus_when_shown("one", true));
        for _ in 0..10 { rt.frame(1.0 / 60.0); if rt.core().focused_key().as_deref() == Some("one") { break; } }
        assert_eq!(rt.core().focused_key().as_deref(), Some("one"), "the first stop can be focused");
        tick(&mut rt);
        assert_eq!(rt.state.last_focus_key.as_deref(), Some("one"), "the focus landed");
        assert_eq!(rt.state.art.as_deref(), Some("/first.jpg"), "the background took its art");

        copy_watch::reset();
        for _ in 0..30 { tick(&mut rt); }
        assert_eq!((copy_watch::focus(), copy_watch::art()), (0, 0), "unchanged focus and artwork were copied every poll");

        rt.update(|_, tx| tx.focus_when_shown("two", true));
        for _ in 0..10 { rt.frame(1.0 / 60.0); if rt.core().focused_key().as_deref() == Some("two") { break; } }
        assert_eq!(rt.core().focused_key().as_deref(), Some("two"), "the second stop can be focused");
        tick(&mut rt);
        for _ in 0..5 { tick(&mut rt); }
        assert_eq!(rt.state.last_focus_key.as_deref(), Some("two"));
        assert_eq!(copy_watch::focus(), 1, "a focus change was copied once");
        assert_eq!(copy_watch::art(), 0, "unchanged artwork was not copied with it");

        copy_watch::reset();
        rt.update(|s, _| s.homes[0].as_mut().unwrap().featured[0].poster = Some("/second.jpg".into()));
        tick(&mut rt);
        for _ in 0..5 { tick(&mut rt); }
        assert_eq!(rt.state.art.as_deref(), Some("/second.jpg"));
        assert_eq!(copy_watch::art(), 1, "an artwork change was copied once");
        assert_eq!(copy_watch::focus(), 0, "unchanged focus was not copied with it");
    }

    /// A film from home over a 2 Mbit/s line, with a 8 GB two-hour copy playing and optionally a 1 GB copy beside it.
    fn away_stall_rt(with_small: bool) -> rune::Runtime<State> {
        let size = if ui::on_tv() { (960.0, 540.0) } else if ui::forced_phone() { (412.0, 900.0) } else { (1440.0, 900.0) };
        let app = rune::App::new(rune::AppSpec::without_init("t", size, ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(Account { account: "signed_in".into(), ..Default::default() });
        s.prefs.source_height = 720;
        s.prefs.server_base = "http://home.invalid".into();
        s.server = ServerState::Connected(ServerStatus { name: "DESKTOP".into(), reachable: true, public: Some(true), ..Default::default() });
        // The stall tests answer only /api/away; no other poll ask (which would overwrite the away server).
        (s.server_due, s.account_at, s.asked.at) = (f64::MAX, f64::MAX, f64::MAX);
        *s.dl.away.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![ui::downloads::AwayLine { device: "home".into(), straight: false, ms: Some(20.0), bps: Some(2_000_000.0) }];
        if let Ok(mut at) = s.dl.away_at.lock() { *at = Some(rune::time::Instant::now()); }
        let mut list = vec![Source {
            key: "own:big".into(), origin: "server".into(), version: "1080p".into(), home: true, size: Some(8.0e9),
            probe: Some(Probe { duration: 7200.0, size: Some(8.0e9), ..Default::default() }),
            server: true, stream: true, ..Default::default()
        }];
        if with_small {
            list.push(Source {
                key: "own:small".into(), origin: "server".into(), version: "720p".into(), home: true, size: Some(1.0e9),
                probe: Some(Probe { duration: 7200.0, size: Some(1.0e9), ..Default::default() }),
                server: true, stream: true, ..Default::default()
            });
        }
        let path = s.sources_path(7, false, None);
        let sources = Sources { sources: list, ..Default::default() };
        // Headless runtime so net::get's test answers land in this state, as the window's do.
        let mut rt = app.with_state(s).headless_runtime(size, rune::Env::new(true, 1.0));
        rt.update(move |s, _| {
            let item = Playing { media_key: "own:big".into(), title: "Film".into(), tmdb: Some(7), ..Default::default() };
            #[cfg(engine)]
            let mut play = s.make_play(item, vec![], Box::new(StillVideo { surface: rune::NativeSurface::new() }), 0.0, false);
            #[cfg(not(engine))]
            let mut play = { s.play(item, vec![]); s.play.take().expect("a play") };
            s.reset_player_popovers();
            play.item.media_key = "own:big".into();
            play.duration = 7200.0;
            play.opened = true;
            play.error = None;
            play.offset = 0.0;
            play.player = None;
            s.play = Some(play);
            s.sources = Some((path, sources));
        });
        rt
    }

    fn stall_tick(rt: &mut rune::Runtime<State>) {
        crate::STALLED.set(true);
        rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); });
        crate::STALLED.set(false);
        rt.frame(1.0 / 60.0);
    }

    /// A stalled film from home on a slow line says so once, then offers the smaller copy or saving it for later.
    #[test]
    fn a_slow_line_is_said_once_on_a_stall_and_offers_a_way_out() {
        let says = |rt: &rune::Runtime<State>, words: &str| rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words)));
        let mut rt = away_stall_rt(true);
        stall_tick(&mut rt);
        assert!(rt.presented("away-stall").is_some(), "the quiet line is shown");
        assert!(says(&rt, "Your line to home is too slow for this copy"));
        assert!(rt.presented("away-smaller").is_some() && rt.presented("away-save").is_none());
        for _ in 0..3 { stall_tick(&mut rt); }
        assert_eq!(rt.elements().iter().filter(|e| e.text.as_deref() == Some("Your line to home is too slow for this copy")).count(), 1, "said once, not a dialog every tick");
        // It is not said again after playback moves and stalls once more.
        rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); });
        rt.frame(1.0 / 60.0);
        assert!(rt.presented("away-stall").is_none(), "gone when it plays again");
        stall_tick(&mut rt);
        assert!(rt.presented("away-stall").is_none(), "once per play");

        // The smaller copy alone is offered and plays.
        let mut rt = away_stall_rt(true);
        stall_tick(&mut rt);
        #[cfg(engine)]
        crate::test_backend(Box::new(StillVideo { surface: rune::NativeSurface::new() }));
        rt.click("away-smaller");
        assert_eq!(rt.state.play.as_ref().unwrap().item.media_key, "own:small");
        assert!(rt.state.play.as_ref().unwrap().slow_line.is_none());

        // With no smaller copy that fits, saving it for later goes through /api/save.
        let mut rt = away_stall_rt(false);
        stall_tick(&mut rt);
        assert!(rt.presented("away-save").is_some() && rt.presented("away-smaller").is_none());
        rt.click("away-save");
        assert_eq!(rt.state.source_note.as_deref(), Some("Starting download…"));
        assert!(rt.state.play.as_ref().unwrap().slow_line.is_none());
        crate::STALLED.set(false);
    }

    /// A stall in a fresh away session asks /api/away for the line, then shows the slow-line offer once it answers.
    #[test]
    fn a_stall_asks_for_the_away_line_when_none_was_known() {
        let mut rt = away_stall_rt(true);
        rt.update(|s, _| {
            s.dl.away.lock().unwrap_or_else(|e| e.into_inner()).clear();
            *s.dl.away_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        });
        let before = rt.state.dl.away_gen.load(std::sync::atomic::Ordering::SeqCst);
        crate::net::test_get("/api/away", Ok(serde_json::json!({ "lines": [{ "device": "home", "straight": false, "ms": 20, "bps": 2_000_000 }] }).to_string()));
        let mut shown = false;
        for _ in 0..8 {
            stall_tick(&mut rt);
            if rt.presented("away-stall").is_some() { shown = true; break; }
        }
        crate::net::test_get("/__away_used__", Ok("null".into()));
        assert!(rt.state.dl.away_gen.load(std::sync::atomic::Ordering::SeqCst) > before, "the stall asked /api/away");
        assert!(shown && rt.presented("away-stall").is_some(), "the line arrives and the slow-line offer appears");
        crate::STALLED.set(false);
    }

    /// A stall with no away line, or no measured rate on it, asks core for no sources; the offer could not use them.
    #[test]
    fn a_stall_without_a_measured_away_line_asks_no_sources() {
        let lines = [
            Vec::new(),
            vec![ui::downloads::AwayLine { device: "home".into(), straight: false, ms: Some(20.0), bps: None }],
        ];
        for line in lines {
            let mut rt = away_stall_rt(true);
            rt.update(move |s, _| {
                *s.dl.away.lock().unwrap_or_else(|e| e.into_inner()) = line;
                s.sources = None;
            });
            stall_tick(&mut rt);
            assert!(rt.state.slow_sources_asked.is_none(), "a stall asked for sources with no measured away line");
            assert!(rt.presented("away-stall").is_none());
        }
        crate::STALLED.set(false);
    }

    /// The engine that plays the slow-line check: on but not stalling, with its own time and length.
    #[cfg(engine)]
    struct StillVideo { surface: rune::NativeSurface }
    #[cfg(engine)]
    impl crate::backend::Backend for StillVideo {
        fn surface(&self) -> &rune::NativeSurface { &self.surface }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { true }
        fn time(&self) -> f64 { 0.0 }
        fn duration(&self) -> f64 { 7200.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, _: bool) {}
        fn seek(&self, _: f64) {}
        fn set_speed(&self, _: f64) {}
        fn set_volume(&self, _: f32) {}
        fn tracks(&self) -> std::sync::Arc<[crate::backend::Track]> { Vec::new().into() }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _: i32) {}
        fn subtitle_track(&self) -> i32 { -1 }
        fn select_subtitle(&self, _: i32) {}
        fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
        fn set_subtitles(&self, _: crate::subs::How) {}
        fn badge(&self) -> Option<String> { None }
        fn reading(&self) -> Option<crate::backend::Reading> { None }
        fn facts(&self, _: f64) -> Vec<(&'static str, String)> { Vec::new() }
    }

    /// On a TV a remote's focus on a slow-line action keeps the controls mounted, so OK presses the action instead of
    /// toggling playback over hidden controls.
    #[test]
    fn a_remote_focus_on_a_slow_line_action_keeps_the_controls() {
        if !ui::on_tv() { return; }
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let item = Playing { media_key: "own:big".into(), title: "Film".into(), tmdb: Some(7), ..Default::default() };
        #[cfg(engine)]
        let mut play = s.make_play(item, vec![], Box::new(StillVideo { surface: rune::NativeSurface::new() }), 0.0, false);
        #[cfg(not(engine))]
        let mut play = { s.play(item, vec![]); s.play.take().expect("a play") };
        play.item.media_key = "own:big".into();
        play.duration = 10.0;
        play.opened = true;
        play.error = None;
        #[cfg(engine)]
        { play.was_playing = true; }
        play.slow_seen = true;
        play.shown_until = 0.0;
        play.controls_pinned = false;
        play.slow_line = Some(SlowOffer { smaller: Some(Source { key: "own:small".into(), home: true, ..Default::default() }), save: None });
        s.play = Some(play);
        let mut rt = rune::Runtime::new(s, ui::view, (960.0, 540.0), rune::Env::new(true, 1.0));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("away-smaller").is_some(), "the slow-line action is on screen");
        rt.update(|_, tx| tx.focus_when_shown("away-smaller", true));
        for _ in 0..3 { rt.frame(1.0 / 60.0); }
        assert_eq!(rt.core().focused_key().as_deref(), Some("away-smaller"));
        crate::STALLED.set(true);
        rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); });
        crate::STALLED.set(false);
        let p = rt.state.play.as_ref().unwrap();
        assert!(p.controls_pinned, "focus on a slow-line action pins the TV controls");
        assert!(p.controls_shown(100.0, true), "so a playing film keeps them mounted past the timer");
    }

    /// On a wide TV the Watch together button sits directly in the transport row; a remote resting on it keeps the
    /// controls mounted past the hide timer, as it does on every other player control.
    #[test]
    fn a_remote_focus_on_watch_together_keeps_the_controls() {
        if !ui::on_tv() { return; }
        let sz = (1800.0, 900.0);
        let app = rune::App::new(rune::AppSpec::without_init("t", sz, ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let item = Playing { media_key: "movie|p|1".into(), title: "Film".into(), ..Default::default() };
        #[cfg(engine)]
        let mut play = s.make_play(item, vec![], Box::new(StillVideo { surface: rune::NativeSurface::new() }), 0.0, false);
        #[cfg(not(engine))]
        let mut play = { s.play(item, vec![]); s.play.take().expect("a play") };
        play.duration = 10.0;
        play.opened = true;
        play.error = None;
        #[cfg(engine)]
        { play.was_playing = true; }
        #[cfg(not(engine))]
        {
            let player = rune::Player::url("about:blank");
            player.play();
            play.player = Some(player);
        }
        // This harness installs no poll, so s.clock stays 0 while frames run: the row is only built while the
        // controls start shown. Then move the hide deadline behind the clock before polling, so only focus pins it.
        play.shown_until = s.clock + 3.0;
        play.controls_pinned = false;
        play.tv_controls_hidden = false;
        s.play = Some(play);
        // The button is there while a room is on; the room itself is put away here.
        rooms::sample(&mut s, "room:player");
        rooms::show_side(&mut s, false);
        let mut rt = rune::Runtime::new(s, ui::view, sz, rune::Env::new(true, 1.0));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("player-room").is_some(), "a wide TV row carries Watch together directly");
        rt.update(|_, tx| tx.focus_when_shown("player-room", true));
        for _ in 0..3 { rt.frame(1.0 / 60.0); }
        assert_eq!(rt.core().focused_key().as_deref(), Some("player-room"));
        rt.update(|s, tx| {
            if let Some(p) = s.play.as_mut() { p.shown_until = s.clock - 1.0; p.tv_controls_hidden = false; }
            let now = s.clock + 0.05;
            crate::poll(s, now, tx);
        });
        let p = rt.state.play.as_ref().unwrap();
        assert!(p.controls_pinned, "focus on Watch together pins the TV controls");
        assert!(p.controls_shown(100.0, true), "so a playing film keeps them mounted past the timer");
    }

    #[cfg(engine)]
    mod alongside {
        use super::*;
        use crate::backend::{self, Backend};
        use crate::in_use::Holder;
        use crate::multiview::{Accepted, Claimed, Multiview, Proposed, Rejected};
        use rune::{NativeSurface, Tx};
        use std::sync::{Arc, Mutex};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        #[derive(Clone)]
        struct Probe {
            surface: NativeSurface,
            log: Arc<Mutex<Vec<String>>>,
            failed: Arc<Mutex<Option<String>>>,
            unsupported: Arc<AtomicBool>,
            ended: Arc<AtomicBool>,
            loading: Arc<AtomicBool>,
            playing: Arc<AtomicBool>,
            at: Arc<Mutex<f64>>,
            dur: Arc<Mutex<f64>>,
            reads: Arc<AtomicUsize>,
            memory: Arc<Mutex<Vec<(u32, u32)>>>,
        }

        impl Probe {
            fn new() -> Self {
                Self { surface: NativeSurface::new(), log: Arc::new(Mutex::new(Vec::new())), failed: Arc::new(Mutex::new(None)),
                    unsupported: Arc::new(AtomicBool::new(false)), ended: Arc::new(AtomicBool::new(false)), loading: Arc::new(AtomicBool::new(false)),
                    playing: Arc::new(AtomicBool::new(false)), at: Arc::new(Mutex::new(0.0)), dur: Arc::new(Mutex::new(0.0)), reads: Arc::new(AtomicUsize::new(0)),
                    memory: Arc::new(Mutex::new(Vec::new())) }
            }
            fn last_memory(&self) -> Option<(u32, u32)> { self.memory.lock().unwrap().last().copied() }
            fn events(&self) -> Vec<String> { self.log.lock().unwrap().clone() }
            fn clear_log(&self) { self.log.lock().unwrap().clear(); }
            fn set_time(&self, t: f64) { *self.at.lock().unwrap() = t; }
            fn set_duration(&self, d: f64) { *self.dur.lock().unwrap() = d; }
            fn set_unsupported(&self) { self.unsupported.store(true, Ordering::Relaxed); }
            fn set_failed(&self, why: &str) { *self.failed.lock().unwrap() = Some(why.to_string()); }
            fn set_ended(&self) { self.ended.store(true, Ordering::Relaxed); }
            fn reads(&self) -> usize { self.reads.load(Ordering::Relaxed) }
            fn reset_reads(&self) { self.reads.store(0, Ordering::Relaxed); }
        }

        impl Backend for Probe {
            fn surface(&self) -> &NativeSurface { &self.surface }
            fn engine_unsupported(&self) -> bool { self.reads.fetch_add(1, Ordering::Relaxed); self.unsupported.load(Ordering::Relaxed) }
            fn failed(&self) -> Option<String> { self.reads.fetch_add(1, Ordering::Relaxed); self.failed.lock().unwrap().clone() }
            fn loading(&self) -> bool { self.reads.fetch_add(1, Ordering::Relaxed); self.loading.load(Ordering::Relaxed) }
            fn ended(&self) -> bool { self.reads.fetch_add(1, Ordering::Relaxed); self.ended.load(Ordering::Relaxed) }
            fn playing(&self) -> bool { self.reads.fetch_add(1, Ordering::Relaxed); self.playing.load(Ordering::Relaxed) }
            fn open_timed_out(&self) -> bool { self.reads.fetch_add(1, Ordering::Relaxed); false }
            fn stalled(&self) -> bool { self.reads.fetch_add(1, Ordering::Relaxed); false }
            fn time(&self) -> f64 { self.reads.fetch_add(1, Ordering::Relaxed); *self.at.lock().unwrap() }
            fn checkpoint(&self) -> f64 { self.reads.fetch_add(1, Ordering::Relaxed); *self.at.lock().unwrap() }
            fn duration(&self) -> f64 { self.reads.fetch_add(1, Ordering::Relaxed); *self.dur.lock().unwrap() }
            fn speed(&self) -> f64 { 1.0 }
            fn set_playing(&self, play: bool) { self.playing.store(play, Ordering::Relaxed); self.log.lock().unwrap().push(format!("playing:{play}")); }
            fn seek(&self, to: f64) { *self.at.lock().unwrap() = to; self.log.lock().unwrap().push(format!("seek:{to}")); }
            fn set_speed(&self, _: f64) {}
            fn set_volume(&self, volume: f32) { self.log.lock().unwrap().push(format!("volume:{volume}")); }
            fn set_audible(&self, on: bool, volume: f32) { self.log.lock().unwrap().push(format!("audible:{on}:{volume}")); }
            fn set_memory(&self, memory: (u32, u32)) { self.memory.lock().unwrap().push(memory); }
            fn tracks(&self) -> Arc<[backend::Track]> { Arc::from(Vec::<backend::Track>::new()) }
            fn audio_track(&self) -> i32 { -1 }
            fn select_audio(&self, _: i32) {}
            fn subtitle_track(&self) -> i32 { -1 }
            fn select_subtitle(&self, _: i32) {}
            fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
            fn set_subtitles(&self, _: crate::subs::How) {}
            fn badge(&self) -> Option<String> { None }
            fn reading(&self) -> Option<backend::Reading> { None }
            fn facts(&self, _: f64) -> Vec<(&'static str, String)> { Vec::new() }
        }

        fn new_state() -> State {
            let handle: rune::AppHandle<State> = rune::AppHandle { shared: Arc::new(Default::default()) };
            crate::first_state(handle, crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true)
        }

        fn item(key: &str, title: &str) -> Playing {
            Playing { title: title.into(), subtitle: Some("Detail".into()), media_key: key.into(), ..Default::default() }
        }

        fn fresh_mv(phone: bool, keys: &[&str]) -> (State, Vec<Probe>) {
            let mut s = new_state();
            s.multiview = Some(Multiview::new_for("s-test".into(), phone));
            s.mv_max = if phone { 2 } else { 4 };
            s.mv_seq = 0;
            s.mv_volume = 1.0;
            s.mv_bound = None;
            s.mv_lanes.clear();
            s.mv_pending.clear();
            s.mv_chooser = false;
            let mut probes = Vec::new();
            for (i, key) in keys.iter().enumerate() {
                let probe = Probe::new();
                crate::test_backend(Box::new(probe.clone()));
                let id = format!("p{i}");
                let playing = item(key, &format!("Title {i}"));
                s.open_claimed_pane(&Proposed::new(id.clone(), playing), &Accepted { id, k: (*key).into(), source: "login".into() });
                probes.push(probe);
            }
            (s, probes)
        }

        #[test]
        fn opening_alongside_keeps_the_single_play_as_the_first_pane() {
            let mut s = new_state();
            let mut tx = Tx::default();
            let probe = Probe::new();
            let p = s.make_play(item("live|u|a", "One"), vec![], Box::new(probe.clone()), 0.0, false);
            s.play = Some(p);
            s.open_alongside("player", &mut tx);
            let m = s.multiview.as_ref().expect("a Multiview session");
            assert_eq!(m.panes.len(), 1);
            assert_eq!((m.panes[0].id.as_str(), m.panes[0].item.media_key.as_str()), ("p0", "live|u|a"));
            assert!(s.mv_chooser, "the chooser opens");
            assert!(!m.session.is_empty());
            assert!(s.play.as_ref().and_then(|p| p.video.as_ref()).is_some(), "the play still drives the pane");
            s.play.as_ref().unwrap().video.as_ref().unwrap().set_playing(true);
            assert!(probe.events().contains(&"playing:true".to_string()), "the proxy reaches the engine");
        }

        /// Each pane opens and reopens asking beside its others, so core's gate keeps their rows on one login.
        #[test]
        fn panes_open_and_reopen_with_beside_so_their_gate_rows_stay() {
            let _ = crate::test_take_urls();
            let (mut s, _probes) = fresh_mv(false, &["movie|p|1", "movie|p|2"]);
            let opened = crate::test_take_urls();
            assert_eq!(opened.len(), 2, "one opening per accepted pane");
            for (lane, url) in &opened {
                assert!(url.contains("&ask=1") && url.contains("&beside=1"), "lane {lane}: {url}");
            }
            assert_eq!(opened.iter().map(|(lane, _)| *lane).collect::<Vec<_>>(), vec![0, 1], "each pane opens on its own lane");
            let probe = Probe::new();
            crate::test_backend(Box::new(probe));
            assert!(s.reopen_pane("p0", 0.0, std::time::Duration::ZERO, false));
            let reopened = crate::test_take_urls();
            assert_eq!(reopened.len(), 1);
            assert!(reopened[0].1.contains("/api/direct?") && reopened[0].1.contains("&ask=1") && reopened[0].1.contains("&beside=1"), "{:?}", reopened[0]);
        }

        #[test]
        fn accepted_panes_open_and_limit_or_holder_rejections_are_explained() {
            let mut s = new_state();
            let mut tx = Tx::default();
            s.open_alongside("game", &mut tx);
            assert!(s.play.is_none(), "opening the chooser starts nothing");
            let a = Probe::new();
            crate::test_backend(Box::new(a.clone()));
            crate::test_claim_reply(Ok(Claimed { accepted: vec![Accepted { id: "p0".into(), k: "live|u|a".into(), source: "login".into() }], ..Default::default() }));
            s.alongside_add(item("live|u|a", "A"), &mut tx);
            let m = s.multiview.as_ref().unwrap();
            assert_eq!(m.panes.len(), 1);
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|a");
            assert!(a.events().iter().any(|e| e.starts_with("audible:true:")), "the first pane hears itself");
            crate::test_claim_reply(Ok(Claimed { rejected: vec![Rejected { id: "p1".into(), why: "limit".into(), holder: None }], note: Some("One stream at a time".into()), ..Default::default() }));
            s.alongside_add(item("live|u|b", "B"), &mut tx);
            assert_eq!(s.multiview.as_ref().unwrap().panes.len(), 1, "a rejected pane never opens");
            assert_eq!(s.multiview.as_ref().unwrap().note.as_deref(), Some("One stream at a time"));
            let holder = Holder { device: "d".into(), name: "Living room TV".into(), title: "Film".into(), ..Default::default() };
            crate::test_claim_reply(Ok(Claimed { rejected: vec![Rejected { id: "p2".into(), why: "holder".into(), holder: Some(holder.clone()) }], ..Default::default() }));
            s.alongside_add(item("live|u|b", "B"), &mut tx);
            assert_eq!(s.multiview.as_ref().unwrap().panes.len(), 1);
            let words = holder.words();
            assert_eq!(s.multiview.as_ref().unwrap().note.as_deref(), Some(words.as_str()));
            assert_eq!(s.mv_holder, Some(holder.clone()));
            assert_eq!(s.mv_holder_key.as_deref(), Some("live|u|b"));
            assert_eq!(s.play.as_ref().unwrap().in_use.holder, None, "the chosen pane keeps its own card absent");
            let c = Probe::new();
            crate::test_backend(Box::new(c.clone()));
            crate::test_login_stop_reply(Ok(serde_json::json!({ "ok": true })));
            crate::test_claim_reply(Ok(Claimed { accepted: vec![Accepted { id: "p3".into(), k: "live|u|b".into(), source: "login".into() }], ..Default::default() }));
            s.stop_it_there();
            let stopped = crate::test_take_stopped();
            assert_eq!(stopped.len(), 1);
            let body: serde_json::Value = serde_json::from_str(&stopped[0]).unwrap();
            assert_eq!(body["k"], "live|u|b", "the refused pane's key is stopped, not the chosen pane's");
            assert_eq!(s.mv_holder, None);
            assert_eq!(s.multiview.as_ref().unwrap().panes.len(), 2);
            assert!(s.multiview.as_ref().unwrap().panes.iter().any(|p| p.item.media_key == "live|u|b"));
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|a");
        }

        #[test]
        fn choosing_a_pane_moves_the_sound_and_the_players_backend_to_it() {
            let (mut s, probes) = fresh_mv(false, &["live|u|a", "live|u|b"]);
            let mut tx = Tx::default();
            for p in &probes { p.clear_log(); }
            s.alongside_choose(1, &mut tx);
            assert_eq!(s.multiview.as_ref().unwrap().chosen, 1);
            assert!(probes[0].events().contains(&"audible:false:0".to_string()));
            assert!(probes[1].events().iter().any(|e| e.starts_with("audible:true:")));
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|b");
            probes[1].clear_log();
            s.play.as_ref().unwrap().video.as_ref().unwrap().set_playing(true);
            assert!(probes[1].events().contains(&"playing:true".to_string()));
            assert!(!probes[0].events().contains(&"playing:true".to_string()));
            s.alongside_choose(99, &mut tx);
            assert_eq!(s.multiview.as_ref().unwrap().chosen, 1, "out of range is ignored");
        }

        #[test]
        fn swap_full_and_back_keep_the_chosen_pane_and_restore_the_layout() {
            let (mut s, probes) = fresh_mv(false, &["live|u|a", "live|u|b", "live|u|c"]);
            let mut tx = Tx::default();
            s.alongside_choose(1, &mut tx);
            s.alongside_layout();
            assert_eq!(s.multiview.as_ref().unwrap().layout, crate::multiview::Arrangement::Grid);
            for p in &probes { p.clear_log(); }
            s.alongside_swap(2);
            let m = s.multiview.as_ref().unwrap();
            assert_eq!(m.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p0", "p2", "p1"]);
            assert_eq!(m.chosen, 1);
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|c");
            assert!(probes[2].events().iter().any(|e| e.starts_with("audible:true:")));
            assert!(probes[0].events().contains(&"audible:false:0".to_string()));
            s.alongside_full(2, &mut tx);
            let m = s.multiview.as_ref().unwrap();
            assert_eq!((m.full, m.chosen), (Some(2), 2));
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|b");
            s.alongside_swap(0);
            assert_eq!(s.multiview.as_ref().unwrap().panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p0", "p2", "p1"], "swap is ignored while full");
            s.alongside_back(&mut tx);
            let m = s.multiview.as_ref().unwrap();
            assert_eq!((m.full, m.chosen, m.layout), (None, 1, crate::multiview::Arrangement::Grid));
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|c");
            s.alongside_back(&mut tx);
            assert!(s.multiview.is_none() && s.play.is_none(), "Back from the grid leaves Multiview");
            assert!(crate::test_take_ended().contains(&"s-test".to_string()));
        }

        #[test]
        fn a_decoder_failure_drops_only_that_pane_and_keeps_the_others_playing() {
            let (mut s, probes) = fresh_mv(false, &["live|u|a", "live|u|b", "live|u|c"]);
            let mut tx = Tx::default();
            s.alongside_choose(1, &mut tx);
            probes[1].set_unsupported();
            crate::test_claim_reply(Ok(Claimed { accepted: vec![
                Accepted { id: "p0".into(), k: "live|u|a".into(), source: "login".into() },
                Accepted { id: "p2".into(), k: "live|u|c".into(), source: "login".into() },
            ], ..Default::default() }));
            assert!(s.poll_multiview(1.0, &mut tx));
            let m = s.multiview.as_ref().unwrap();
            assert_eq!(m.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p0", "p2"]);
            assert_eq!(m.note.as_deref(), Some("This device can't decode 3 streams at once; playing 2"));
            assert!(!s.mv_lanes.contains_key("p1"), "the failed pane's lane is freed");
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|c");
            assert!(probes[2].events().iter().any(|e| e.starts_with("audible:true:")));
        }

        #[test]
        fn closing_panes_keeps_the_rest_and_closing_the_last_stops_the_player() {
            let (mut s, probes) = fresh_mv(false, &["live|u|a", "live|u|b"]);
            let mut tx = Tx::default();
            s.alongside_close(1, &mut tx);
            assert!(s.multiview.is_none(), "one pane left is the ordinary single player again");
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|a");
            assert!(!s.mv_lanes.contains_key("p1"));
            assert!(crate::test_take_ended().contains(&"s-test".to_string()));
            probes[0].clear_log();
            s.play.as_ref().unwrap().video.as_ref().unwrap().set_playing(true);
            assert!(probes[0].events().contains(&"playing:true".to_string()), "the kept backend still plays");
            let (mut s, _probes) = fresh_mv(false, &["live|u|a"]);
            s.mv_chooser = true;
            s.alongside_close(99, &mut tx);
            assert_eq!(s.multiview.as_ref().unwrap().panes.len(), 1, "out of range does nothing");
            s.alongside_close(0, &mut tx);
            assert!(s.multiview.is_none() && s.play.is_none());
            assert!(crate::test_take_ended().contains(&"s-test".to_string()));
        }

        #[test]
        fn a_phone_refuses_a_third_pane_without_asking_anyone() {
            let (mut s, _probes) = fresh_mv(true, &["live|u|a", "live|u|b"]);
            let mut tx = Tx::default();
            crate::test_claim_reply(Err("must not be asked".into()));
            s.alongside_add(item("live|u|c", "C"), &mut tx);
            assert_eq!(s.multiview.as_ref().unwrap().panes.len(), 2);
            assert!(s.mv_pending.is_empty());
            assert_eq!(s.multiview.as_ref().unwrap().note.as_deref(), Some("This device can play at most 2 streams at once."));
            assert!(crate::test_claim_pending(), "no claim was sent for the refused third pane");
            crate::test_clear_claim();
        }

        #[test]
        fn stop_releases_the_core_session_and_saves_every_panes_position() {
            let (mut s, probes) = fresh_mv(false, &["movie|u|a", "movie|u|b"]);
            let mut tx = Tx::default();
            for p in &probes { p.set_time(30.0); p.set_duration(120.0); }
            s.alongside_choose(1, &mut tx);
            crate::test_take_positions();
            s.stop(&mut tx);
            assert!(crate::test_take_ended().contains(&"s-test".to_string()));
            let positions = crate::test_take_positions();
            let bodies: Vec<serde_json::Value> = positions.iter().map(|b| serde_json::from_str(b).unwrap()).collect();
            assert_eq!(bodies.len(), 2, "both the chosen and the other pane save their place");
            for key in ["movie|u|a", "movie|u|b"] {
                let body = bodies.iter().find(|b| b["key"] == key).expect("position for each pane");
                assert_eq!(body["p"], 30000);
                assert_eq!(body["d"], 120000);
            }
            assert!(s.multiview.is_none() && s.play.is_none());
        }

        #[cfg(linked)]
        #[test]
        fn presence_lists_one_row_per_pane_with_the_chosen_id() {
            let (mut s, probes) = fresh_mv(false, &["live|u|a", "live|u|b"]);
            let mut tx = Tx::default();
            probes[0].playing.store(true, Ordering::Relaxed);
            probes[1].playing.store(true, Ordering::Relaxed);
            s.alongside_choose(1, &mut tx);
            crate::devices::say(&mut s);
            let p = crate::devices::last_presence().expect("a presence was sent");
            let panes = p["panes"].as_array().expect("panes array");
            assert_eq!(panes.len(), 2);
            assert_eq!(panes[0]["id"], "p0");
            assert_eq!(panes[1]["id"], "p1");
            assert_eq!(panes[0]["item"]["playlist"], "u");
            assert_eq!(panes[0]["item"]["id"], "a");
            assert_eq!(panes[1]["item"]["kind"], "live");
            assert_eq!(panes[1]["title"], "Title 1");
            assert_eq!(panes[1]["detail"], "Detail");
            assert_eq!(panes[1]["playing"], true);
            assert_eq!(p["chosen"], "p1");
            assert_eq!(p["item"]["id"], "b", "the old single item is the chosen pane");
        }

        #[test]
        fn finishing_credits_in_multiview_releases_the_whole_session() {
            let (mut s, probes) = fresh_mv(false, &["movie|u|a", "movie|u|b"]);
            let mut tx = Tx::default();
            for p in &probes { p.set_time(10.0); p.set_duration(120.0); }
            crate::test_take_positions();
            let _ = crate::test_take_ended();
            s.finish_credits(&mut tx);
            assert!(s.multiview.is_none() && s.play.is_none());
            assert!(s.mv_lanes.is_empty(), "no pane backend is left alive");
            assert!(crate::test_take_ended().contains(&"s-test".to_string()));
            let positions = crate::test_take_positions();
            let bodies: Vec<serde_json::Value> = positions.iter().map(|b| serde_json::from_str(b).unwrap()).collect();
            let chosen = bodies.iter().find(|b| b["key"] == "movie|u|a").expect("chosen completion");
            assert_eq!((chosen["p"].as_i64(), chosen["d"].as_i64(), chosen["final"].as_bool()), (Some(120000), Some(120000), Some(true)));
            let other = bodies.iter().find(|b| b["key"] == "movie|u|b").expect("other pane saved");
            assert_eq!(other["p"], 10000);
        }

        #[test]
        fn closing_the_chooser_or_a_pane_leaves_the_last_one_to_the_single_player() {
            let mut s = new_state();
            let mut tx = Tx::default();
            let probe = Probe::new();
            let p = s.make_play(item("live|u|a", "One"), vec![], Box::new(probe.clone()), 0.0, false);
            s.play = Some(p);
            s.open_alongside("player", &mut tx);
            assert!(s.multiview.is_some() && s.mv_chooser);
            let esc = rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() };
            crate::on_key_inner(&mut s, &esc, &mut tx);
            assert!(!s.mv_chooser);
            assert!(s.multiview.is_none(), "one pane with the chooser closed is ordinary single play");
            assert!(s.mv_lanes.is_empty() && s.mv_book.is_empty());
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|a");
            assert!(!crate::test_take_ended().is_empty(), "the core session was ended");
            probe.clear_log();
            s.play.as_ref().unwrap().video.as_ref().unwrap().set_playing(true);
            assert!(probe.events().contains(&"playing:true".to_string()), "the chosen backend keeps playing");

            let mut s = new_state();
            s.open_alongside("game", &mut tx);
            assert!(s.multiview.is_some() && s.play.is_none());
            crate::on_key_inner(&mut s, &esc, &mut tx);
            assert!(s.multiview.is_none() && s.play.is_none(), "cancelling an empty chooser releases the session");
            assert!(!crate::test_take_ended().is_empty());
        }

        #[test]
        fn closing_the_chooser_keeps_a_claim_still_on_its_way() {
            let mut s = new_state();
            let mut tx = Tx::default();
            let preview = Probe::new();
            s.live.test_preview("live|u|a", Box::new(preview.clone()));
            s.open_alongside("game", &mut tx);
            s.mv_pending.push(Proposed::new("p0", item("live|u|a", "A")));
            let esc = rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() };
            crate::on_key_inner(&mut s, &esc, &mut tx);
            assert!(!s.mv_chooser);
            assert!(s.multiview.is_some(), "closing the chooser keeps the session for the claim on its way");
            assert_eq!(s.mv_pending.len(), 1, "the pending pane is not cleared");
            assert!(crate::test_take_ended().is_empty(), "the session was not ended under the claim");
            s.settle_multiview(&mut tx);
            assert!(s.multiview.is_some() && s.mv_pending.len() == 1, "settling also waits for the answer");
            assert!(crate::test_take_ended().is_empty());
            s.release_multiview();
            assert!(s.multiview.is_some() && s.mv_pending.len() == 1, "the chooser's empty-session release also waits");
            assert!(crate::test_take_ended().is_empty());
        }

        #[test]
        fn a_pending_claim_holds_the_last_pane_until_it_is_answered() {
            let (mut s, probes) = fresh_mv(false, &["live|u|a", "live|u|b"]);
            let mut tx = Tx::default();
            s.mv_pending.push(Proposed::new("p2", item("live|u|c", "C")));
            crate::test_claim_reply(Ok(Claimed::default()));
            let _ = crate::test_take_ended();
            s.alongside_close(1, &mut tx);
            assert!(s.multiview.is_some(), "one pane left with a claim in flight stays in Multiview until the answer");
            assert!(!crate::test_claim_pending(), "closing the pane sends the claim instead of settling");
            assert!(s.mv_pending.is_empty());
            assert!(crate::test_take_ended().is_empty(), "the session was not ended before the claim was answered");
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|a", "the remaining pane keeps its chosen play");
            s.settle_multiview(&mut tx);
            assert!(s.multiview.is_none(), "with the answer in and no chooser, one pane settles to the ordinary player");
            assert!(s.mv_lanes.is_empty() && s.mv_book.is_empty());
            assert!(crate::test_take_ended().contains(&"s-test".to_string()));
            probes[0].clear_log();
            s.play.as_ref().unwrap().video.as_ref().unwrap().set_playing(true);
            assert!(probes[0].events().contains(&"playing:true".to_string()), "the kept backend still plays");
        }

        #[test]
        fn a_dropped_or_ended_pane_reconnects_while_the_other_keeps_playing() {
            let (mut s, probes) = fresh_mv(false, &["live|u|a", "live|u|b"]);
            let mut tx = Tx::default();
            let r0 = Probe::new();
            crate::test_backend(Box::new(r0.clone()));
            probes[0].set_failed("5XX: the provider dropped it");
            assert!(s.poll_multiview(1.0, &mut tx));
            assert_eq!(s.multiview.as_ref().unwrap().panes.len(), 2);
            assert!(r0.events().iter().any(|e| e.starts_with("audible:true:")), "the chosen pane's replacement is audible");
            assert!(s.play.as_ref().unwrap().error.is_none());
            probes[0].clear_log();
            let r1 = Probe::new();
            crate::test_backend(Box::new(r1.clone()));
            probes[1].set_ended();
            assert!(s.poll_multiview(2.0, &mut tx));
            assert!(r1.events().iter().any(|e| e.starts_with("audible:false:")), "the other pane's replacement stays silent");
            assert_eq!(s.play.as_ref().unwrap().item.media_key, "live|u|a");
            r0.clear_log();
            s.play.as_ref().unwrap().video.as_ref().unwrap().set_playing(true);
            assert!(r0.events().contains(&"playing:true".to_string()), "the chosen pane's replacement is still driven");
            assert!(!probes[0].events().contains(&"playing:true".to_string()), "the dropped backend is left alone");
        }

        #[test]
        fn switching_the_chosen_pane_saves_a_normal_checkpoint_not_a_final_stop() {
            let (mut s, probes) = fresh_mv(false, &["movie|u|a", "movie|u|b"]);
            let mut tx = Tx::default();
            for p in &probes { p.set_time(100.0); p.set_duration(120.0); }
            crate::test_take_positions();
            s.alongside_choose(1, &mut tx);
            s.alongside_choose(0, &mut tx);
            let positions = crate::test_take_positions();
            let bodies: Vec<serde_json::Value> = positions.iter().map(|b| serde_json::from_str(b).unwrap()).collect();
            assert_eq!(bodies.len(), 2, "each switch checkpoints the pane it leaves");
            for body in &bodies {
                assert_eq!((body["p"].as_i64(), body["d"].as_i64()), (Some(100_000), Some(120_000)));
                assert_ne!(body["final"].as_bool(), Some(true), "a continuing pane is not reported stopped or watched: {body}");
            }
            assert_eq!(bodies.iter().map(|b| b["key"].as_str()).collect::<Vec<_>>(), [Some("movie|u|a"), Some("movie|u|b")]);
        }

        #[test]
        fn every_pane_is_rebalanced_inside_the_shared_budget_as_panes_open_and_close() {
            let (mut s, mut probes) = fresh_mv(false, &["movie|u|a"]);
            let prefs = s.prefs.clone();
            let share = |n: usize| crate::multiview::pane_memory(&prefs, n, crate::ui::tv_layout());
            let full = (prefs.film_memory(false), prefs.film_memory(true));
            assert_eq!(probes[0].last_memory(), Some(share(1)), "one Multiview pane is inside the session total");
            for (i, key) in ["movie|u|b", "movie|u|c", "movie|u|d"].into_iter().enumerate() {
                let probe = Probe::new();
                crate::test_backend(Box::new(probe.clone()));
                let id = format!("p{}", i + 1);
                s.open_claimed_pane(&Proposed::new(id.clone(), item(key, "Added")), &Accepted { id, k: key.into(), source: "login".into() });
                probes.push(probe);
                let count = probes.len();
                for (n, p) in probes.iter().enumerate() {
                    assert_eq!(p.last_memory(), Some(share(count)), "pane {n} follows the count {count}");
                }
                assert!(count as u64 * u64::from(share(count).0) <= u64::from(full.0), "never over the configured total");
            }
            let mut tx = Tx::default();
            crate::test_claim_reply(Ok(Claimed::default()));
            s.alongside_close(3, &mut tx);
            for p in probes.iter().take(3) { assert_eq!(p.last_memory(), Some(share(3)), "closing gives every remaining pane a third"); }
            crate::test_claim_reply(Ok(Claimed::default()));
            s.alongside_close(2, &mut tx);
            for p in probes.iter().take(2) { assert_eq!(p.last_memory(), Some(share(2)), "closing again gives both halves"); }
            s.alongside_close(1, &mut tx);
            assert_eq!(probes[0].last_memory(), Some(full), "the ordinary single player gets its full budget back");
            assert!(s.multiview.is_none());
            crate::test_clear_claim();
        }

        #[test]
        fn an_existing_single_player_is_brought_into_the_shared_budget_when_it_joins_multiview() {
            let mut s = new_state();
            let mut tx = Tx::default();
            let prefs = s.prefs.clone();
            let share = |n: usize| crate::multiview::pane_memory(&prefs, n, crate::ui::tv_layout());
            let existing = Probe::new();
            let p = s.make_play(item("movie|u|a", "A"), vec![], Box::new(existing.clone()), 0.0, false);
            s.play = Some(p);
            s.open_alongside("player", &mut tx);
            assert_eq!(existing.last_memory(), Some(share(1)), "one pane stays inside the session total");
            let added = Probe::new();
            crate::test_backend(Box::new(added.clone()));
            s.open_claimed_pane(&Proposed::new("p1", item("movie|u|b", "B")), &Accepted { id: "p1".into(), k: "movie|u|b".into(), source: "login".into() });
            assert_eq!(existing.last_memory(), Some(share(2)), "the pre-existing player is lowered, not left at full");
            assert_eq!(added.last_memory(), Some(share(2)));
        }

        #[test]
        fn switching_panes_flushes_and_replaces_the_per_item_play_state_and_saves_the_outgoing_position() {
            let (mut s, probes) = fresh_mv(false, &["movie|u|a", "movie|u|b"]);
            let mut tx = Tx::default();
            for p in &probes { p.set_time(10.0); p.set_duration(120.0); }
            {
                let p = s.play.as_mut().unwrap();
                p.head_done = true;
                p.head_uploaded = true;
                p.pcm_head_done = true;
                p.pcm_head_uploaded = true;
                p.tail_done = true;
                p.pcm_tail_done = true;
                p.intro_ref = std::sync::Arc::from(vec![1u32, 2]);
                p.credits_ref = std::sync::Arc::from(vec![3u32]);
                p.skips_checked_at = 99.0;
                p.lead = 7.0;
                p.has_played = true;
                p.tap_gen = 5;
                p.tap_pts = 3.0;
                p.tap_from = 10;
                p.head_from = 2.0;
                p.tail_from = 2.0;
                p.tail_active = true;
                p.tail_sent = 4;
            }
            crate::test_take_positions();
            s.alongside_choose(1, &mut tx);
            let p = s.play.as_ref().unwrap();
            assert_eq!(p.item.media_key, "movie|u|b");
            assert!(!p.head_done && !p.head_uploaded && !p.pcm_head_done && !p.pcm_head_uploaded && !p.tail_done && !p.pcm_tail_done && !p.tail_active);
            assert!(p.intro_ref.is_empty() && p.credits_ref.is_empty());
            assert_eq!(p.skips_checked_at, 0.0);
            assert_eq!(p.lead, f64::NEG_INFINITY);
            assert!(!p.has_played);
            assert_eq!(p.tap_gen, u32::MAX);
            assert_eq!((p.tap_pts, p.tap_from, p.head_from, p.tail_from, p.tail_sent), (-1.0, 0, 0.0, 0.0, 0));
            let positions = crate::test_take_positions();
            let bodies: Vec<serde_json::Value> = positions.iter().map(|b| serde_json::from_str(b).unwrap()).collect();
            let old = bodies.iter().find(|b| b["key"] == "movie|u|a").expect("the outgoing pane was saved on switch");
            assert_eq!(old["p"], 10000);
        }

        #[test]
        fn retry_in_multiview_reopens_the_chosen_pane_on_its_lane() {
            let (mut s, _probes) = fresh_mv(false, &["live|u|a", "live|u|b"]);
            let replacement = Probe::new();
            crate::test_backend(Box::new(replacement.clone()));
            s.play.as_mut().unwrap().error = Some("Couldn't play this".into());
            s.retry_playback();
            assert!(s.play.as_ref().unwrap().error.is_none());
            assert!(replacement.events().iter().any(|e| e.starts_with("audible:true:")), "the chosen pane reopened audible");
            assert_eq!(s.multiview.as_ref().unwrap().panes.len(), 2);
        }

        #[test]
        fn adding_the_previewed_channel_takes_over_its_preview_instead_of_opening_another_stream() {
            let mut s = new_state();
            let mut tx = Tx::default();
            let preview = Probe::new();
            s.live.test_preview("live|u|a", Box::new(preview.clone()));
            let unused = Probe::new();
            crate::test_backend(Box::new(unused.clone()));
            s.open_alongside("game", &mut tx);
            assert!(!s.live.test_preview_live(), "the preview is off the page while the chooser is open");
            assert!(s.mv_preview.as_ref().is_some_and(|(k, _)| k == "live|u|a"));
            crate::test_claim_reply(Ok(Claimed { accepted: vec![Accepted { id: "p0".into(), k: "live|u|a".into(), source: "login".into() }], ..Default::default() }));
            s.alongside_add(item("live|u|a", "A"), &mut tx);
            assert!(!s.live.test_preview_live(), "the preview was taken over");
            assert!(unused.events().is_empty(), "no second backend was opened");
            assert_eq!(crate::TEST_BACKENDS.with(|q| q.borrow().len()), 1, "the queued backend was not used");
            s.play.as_ref().unwrap().video.as_ref().unwrap().set_playing(true);
            assert!(preview.events().contains(&"playing:true".to_string()), "the pane drives the preview's backend");
            assert!(unused.events().is_empty(), "the queued backend stayed untouched");
            crate::TEST_BACKENDS.with(|q| q.borrow_mut().clear());
        }

        #[test]
        fn a_non_chosen_pane_saves_its_position_while_it_plays() {
            let (mut s, probes) = fresh_mv(false, &["movie|u|a", "movie|u|b"]);
            let mut tx = Tx::default();
            for p in &probes { p.set_time(10.0); p.set_duration(120.0); }
            s.alongside_choose(1, &mut tx);
            crate::test_take_positions();
            probes[0].set_time(15.0);
            s.poll_multiview(1.0, &mut tx);
            let positions = crate::test_take_positions();
            let bodies: Vec<serde_json::Value> = positions.iter().map(|b| serde_json::from_str(b).unwrap()).collect();
            let body = bodies.iter().find(|b| b["key"] == "movie|u|a").expect("the non-chosen pane saved its place");
            assert_eq!((body["p"].as_i64(), body["d"].as_i64()), (Some(15000), Some(120000)));
        }

        #[test]
        fn title_pages_remember_their_streams_however_they_arrived() {
            let mut s = new_state();
            let card = crate::model::Card { key: "movie:9".into(), title: "Saved Film".into(), tmdb: Some(9), ..Default::default() };
            let page = crate::model::TitlePage {
                card: card.clone(),
                copies: vec![crate::model::Copy { label: "HD".into(), media_key: "movie|u|9".into(), provider: "A".into(), ..Default::default() }],
                ..Default::default()
            };
            let has = |key: &str| crate::ui::live::cached_title_streams().iter().any(|t| t.rows.iter().any(|r| r.item.media_key.as_str() == key));
            // The answer to a title page ask.
            crate::ui::live::forget_title_streams();
            s.titles.push_back((1.0, Open { card: card.clone(), page: None, season: 1, downloaded_only: false, guide: vec![], late: true, sources: None, person: None }));
            assert!(!s.take_title(1.0, false, 9, false, Ok(page.clone())));
            assert!(has("movie|u|9"), "take_title remembers the page's streams");
            // Reopening a cached title page before poll clears it.
            crate::ui::live::forget_title_streams();
            s.title(card);
            assert!(has("movie|u|9"), "the cached title page remembers its streams");
            // An owned title's answer (no TMDB id).
            crate::ui::live::forget_title_streams();
            let owned = crate::model::Card { key: "own-film".into(), title: "Own Film".into(), owned: true, ..Default::default() };
            let owned_page = crate::model::TitlePage {
                card: owned.clone(),
                own: vec![crate::model::Episode { label: "My File".into(), media_key: "own:file1".into(), ..Default::default() }],
                ..Default::default()
            };
            s.open.push(Open { card: owned, page: None, season: 1, downloaded_only: false, guide: vec![], late: true, sources: None, person: None });
            s.take_owned_title("own-film", owned_page);
            assert!(has("own:file1"), "the owned-title answer remembers its own file");
            assert!(s.open.last().unwrap().page.is_some());
            // The player's episode sheet's title page.
            let mut tx = Tx::default();
            s.take_player_title(page, false, &mut tx);
            assert!(has("movie|u|9"), "take_player_title remembers the show's streams");
            crate::ui::live::forget_title_streams();
        }

        #[test]
        fn one_poll_reads_each_panes_backend_once_not_twice() {
            let (mut s, probes) = fresh_mv(false, &["movie|u|a", "movie|u|b"]);
            let mut tx = Tx::default();
            for p in &probes { p.set_time(10.0); p.set_duration(120.0); }
            s.alongside_choose(1, &mut tx);
            s.poll_multiview(1.0, &mut tx);
            crate::test_take_positions();
            for p in &probes { p.reset_reads(); }
            let polls = 10;
            for _ in 0..polls { s.poll_multiview(1.0, &mut tx); }
            let reads: usize = probes.iter().map(|p| p.reads()).sum();
            // A quiet poll reads each pane's backend once: engine_unsupported plus pane_obs's seven fields, 8 per pane.
            // Reading again to save or wake adds two reads per affected pane and must fail, so pin the exact count.
            for (i, p) in probes.iter().enumerate() {
                assert_eq!(p.reads(), polls * 8, "pane {i}'s backend was read {} times by {polls} quiet polls, expected {}", p.reads(), polls * 8);
            }
            assert_eq!(reads, polls * 16, "ten quiet polls of two panes read their backends {reads} times");
        }

        /// Stalled panes carry their reason in the chosen language in their state, so the tile and the chosen player agree.
        #[test]
        fn a_failed_pane_carries_its_reason_in_the_chosen_language() {
            let _locale = crate::i18n::lock_locale();
            let _rune = rune::labels::test_lock();
            struct RestoreEnglish;
            impl Drop for RestoreEnglish { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
            let _restore = RestoreEnglish;
            crate::i18n::install(crate::i18n::LanguagePref::De);
            let (mut s, _probes) = fresh_mv(false, &["live|u|a", "live|u|b"]);
            let mut tx = Tx::default();
            s.alongside_choose(1, &mut tx);
            let mut changed = false;
            s.mark_pane_failed("p0", crate::NEVER_PLAYED, crate::cannot_play(crate::NEVER_PLAYED), &mut changed);
            assert!(changed);
            assert_eq!(s.multiview.as_ref().unwrap().panes[0].state,
                crate::multiview::PaneState::Failed(crate::t!("it never began").to_owned()), "the tile shows German, not the marker");
            s.alongside_choose(0, &mut tx);
            assert_eq!(s.play.as_ref().unwrap().error.as_deref(), Some(crate::t!("it never began")), "the chosen player shows German too");
            s.alongside_choose(1, &mut tx);
            changed = false;
            s.mark_pane_failed("p0", crate::STOPPED_COMING, crate::cannot_play(crate::STOPPED_COMING), &mut changed);
            assert_eq!(s.multiview.as_ref().unwrap().panes[0].state,
                crate::multiview::PaneState::Failed(crate::t!("it stopped coming").to_owned()));
        }

        /// A live pane that ends for good names it in German on its tile and when chosen, not the English marker.
        #[test]
        fn a_live_pane_that_ends_for_good_reads_in_the_chosen_language() {
            let _locale = crate::i18n::lock_locale();
            let _rune = rune::labels::test_lock();
            struct RestoreEnglish;
            impl Drop for RestoreEnglish { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
            let _restore = RestoreEnglish;
            crate::i18n::install(crate::i18n::LanguagePref::De);
            let (mut s, probes) = fresh_mv(false, &["live|u|a", "live|u|b"]);
            let mut tx = Tx::default();
            s.mv_book.get_mut("p0").unwrap().recovery_tries = 4;
            probes[0].set_ended();
            assert!(s.poll_multiview(1.0, &mut tx));
            assert_eq!(s.multiview.as_ref().unwrap().panes[0].state,
                crate::multiview::PaneState::Failed(crate::t!("The live broadcast ended.").to_owned()));
            assert_eq!(s.play.as_ref().unwrap().error.as_deref(), Some(crate::t!("The live broadcast ended.")));
            s.alongside_choose(1, &mut tx);
            s.alongside_choose(0, &mut tx);
            assert_eq!(s.play.as_ref().unwrap().error.as_deref(), Some(crate::t!("The live broadcast ended.")));
        }

        /// Playback faults leave the device in fixed English, whatever language the app is showing.
        #[test]
        fn playback_faults_leave_in_fixed_english_for_other_devices() {
            let _locale = crate::i18n::lock_locale();
            let _rune = rune::labels::test_lock();
            struct RestoreEnglish;
            impl Drop for RestoreEnglish { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
            let _restore = RestoreEnglish;
            crate::i18n::install(crate::i18n::LanguagePref::De);
            let run = |unsupported: bool, why: &str| -> Vec<String> {
                crate::test_take_faults();
                let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
                let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
                s.asked.at = f64::MAX;
                s.server_due = f64::MAX;
                let probe = Probe::new();
                probe.set_failed(why);
                if unsupported { probe.set_unsupported(); }
                s.play = Some(s.make_play(item("movie|u|a", "Film"), vec![], Box::new(probe.clone()), 0.0, false));
                let mut tx = Tx::default();
                crate::poll(&mut s, 1.0, &mut tx);
                crate::test_take_faults()
            };
            assert_eq!(run(true, "HTTP 400: codec"), ["the player can't play this (HTTP 400: codec)".to_string()]);
            assert_eq!(run(false, "HTTP 400: broken"), ["couldn't play this (HTTP 400: broken)".to_string()]);
        }
    }

    struct StartupEnglish;

    impl StartupEnglish {
        fn new() -> Self { crate::i18n::install(i18n::LanguagePref::En); StartupEnglish }
    }

    impl Drop for StartupEnglish {
        fn drop(&mut self) { crate::i18n::install(i18n::LanguagePref::En); }
    }

    fn startup_runtime(prefs: prefs::Prefs) -> rune::Runtime<State> {
        let app = App::new(AppSpec::without_init("t", (900.0, 700.0), ui::view));
        let s = startup_state(app.handle(), prefs, None);
        rune::Runtime::new(s, ui::view, (900.0, 700.0), rune::Env::new(true, 1.0))
    }

    /// Points net's posts at a refused port so the language POST cannot reach a core; holds net's test lock.
    struct StartupOffline { _lock: std::sync::MutexGuard<'static, ()> }

    impl StartupOffline {
        fn new() -> Self {
            let lock = crate::net::test_lock();
            crate::net::set_manual_here("http://127.0.0.1:1".into(), String::new());
            StartupOffline { _lock: lock }
        }
    }

    impl Drop for StartupOffline {
        fn drop(&mut self) { crate::net::clear_manual_here(); }
    }

    #[test]
    fn startup_auto_follows_the_system_language_before_the_first_view() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = StartupEnglish::new();
        crate::i18n::install(i18n::LanguagePref::Auto);
        let auto = crate::i18n::tag();
        let other = if auto == "fr" { i18n::LanguagePref::En } else { i18n::LanguagePref::Fr };
        crate::i18n::install(other);
        assert_eq!(crate::i18n::tag(), other.code(), "the test starts on a different language");
        let rt = startup_runtime(prefs::Prefs { welcomed: true, language: "auto".into(), ..Default::default() });
        assert_eq!(crate::i18n::tag(), auto, "startup resolves Auto from the device's languages, not the previous locale");
        assert_eq!(Dest::Settings.label(), crate::t!("Settings"));
        let _ = rt;
    }

    #[test]
    fn startup_explicit_english_stays_english_on_a_french_device() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = StartupEnglish::new();
        crate::i18n::install(i18n::LanguagePref::Fr);
        assert_eq!(crate::i18n::tag(), "fr");
        let rt = startup_runtime(prefs::Prefs { welcomed: true, language: "en".into(), ..Default::default() });
        assert_eq!(crate::i18n::tag(), "en", "explicit English wins over the device's French");
        assert_eq!((Dest::Settings.label(), PersonalCollection::Watching.label()), ("Settings", "Continue watching"));
        let _ = rt;
    }

    #[test]
    fn switching_profiles_changes_the_visible_strings() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = StartupEnglish::new();
        let mut rt = startup_runtime(prefs::Prefs { welcomed: true, language: "en".into(), ..Default::default() });
        assert_eq!((Dest::Settings.label(), PersonalCollection::Watching.label()), ("Settings", "Continue watching"));
        rt.update(|s, tx| {
            s.take_profiles(serde_json::json!({ "profiles": [
                { "id": "main", "name": "", "colour": 0, "active": true, "subtitles": null, "language": "fr" }
            ] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("en", "fr"), "the profile wins locally without rewriting the device choice");
        });
        assert_eq!((Dest::Settings.label(), PersonalCollection::Watching.label()), ("Paramètres", "Reprendre la lecture"));
        let mark = Mark { card: std::rc::Rc::new(Card::default()), season: None, episode: None, on: true };
        assert_eq!(mark.words(), "Marquer comme vu");
        rt.update(|s, tx| {
            s.take_profiles(serde_json::json!({ "profiles": [
                { "id": "main", "name": "", "colour": 0, "active": false, "subtitles": null, "language": "fr" },
                { "id": "sam", "name": "Sam", "colour": 1, "active": true, "subtitles": null, "language": "es" }
            ] }), tx);
        });
        assert_eq!((crate::i18n::tag(), Dest::Settings.label(), mark.words().as_str()), ("es", "Ajustes", "Marcar como visto"));
    }

    #[test]
    fn an_older_core_without_profile_language_keeps_the_local_choice() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _offline = StartupOffline::new();
        let _restore = StartupEnglish::new();
        let mut rt = startup_runtime(prefs::Prefs { welcomed: true, language: "en".into(), ..Default::default() });
        rt.update(|s, tx| {
            s.set_language(i18n::LanguagePref::Es, tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("es", "es"));
            // An older core's /api/profiles carries no language field: the local choice stays.
            s.take_profiles(serde_json::json!({ "profiles": [
                { "id": "main", "name": "", "colour": 0, "active": true, "subtitles": null }
            ] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("es", "es"));
            assert!(s.prefs.profile_languages.is_empty(), "the old core's answer clears the profile cache, not the local choice");
        });
        assert_eq!(Dest::Settings.label(), "Ajustes");
    }

    #[test]
    fn a_corrupt_saved_language_falls_back_to_auto_at_startup() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = StartupEnglish::new();
        let mut prefs: prefs::Prefs = serde_json::from_str(r#"{"welcomed":true,"language":"klingon"}"#).unwrap();
        prefs.normalize();
        assert_eq!((prefs.language.as_str(), prefs.startup_language()), ("auto", i18n::LanguagePref::Auto));
        crate::i18n::install(i18n::LanguagePref::Auto);
        let auto = crate::i18n::tag();
        let other = if auto == "fr" { i18n::LanguagePref::En } else { i18n::LanguagePref::Fr };
        crate::i18n::install(other);
        let rt = startup_runtime(prefs);
        assert_eq!(crate::i18n::tag(), auto, "a corrupt saved language starts on Auto, following the device");
        let _ = rt;
    }

    #[test]
    fn spanish_episode_labels_use_t_for_temporada() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = StartupEnglish::new();
        crate::i18n::install(i18n::LanguagePref::Es);
        assert_eq!(crate::tf!("app.episodeNamed", "season" => 2, "episode" => 5, "name" => "Nombre"), "T2 E5 · Nombre");
        assert_eq!(crate::tf!("app.markEpisodeWatched", "season" => 2, "episode" => 5), "Marcar T2 E5 como visto");
        assert_eq!(crate::tf!("app.markEpisodeUnwatched", "season" => 2, "episode" => 5), "Marcar T2 E5 como no visto");
    }

    /// A 400 answer from core still carries its JSON `error` words instead of ureq's status text.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_post_keeps_cores_error_body() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = r#"{"error":"Trakt isn't set up in this build."}"#;
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // All of it, its body too: closing with some unread resets the line, and the answer with it.
            let (mut request, mut some) = (Vec::new(), [0u8; 2048]);
            while !request.ends_with(b"\r\n\r\n{}") { let n = stream.read(&mut some).unwrap(); assert!(n > 0); request.extend_from_slice(&some[..n]); }
            write!(stream, "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        });
        let got = send_reply(&format!("http://{addr}/api/integrations/trakt/start"), "{}");
        server.join().unwrap();
        assert_eq!(got.unwrap()["error"], "Trakt isn't set up in this build.", "the refusal's error words are kept");
    }

    /// A failed poll waits another interval and keeps its code; a refusal ends the wait and its words show.
    #[test]
    fn a_failed_poll_waits_and_a_refusal_ends_the_wait() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.clock = 10.0;
        s.dest = Dest::Settings;
        s.integration_pending = Some(serde_json::json!({ "service": "trakt", "code": "ABCD-1234", "interval": 5 }));
        s.integration_poll_at = 10.0;
        let mut rt = app.with_state(s).headless_runtime((900.0, 700.0), rune::Env::new(true, 1.0));
        for _ in 0..3 { rt.frame(1.0 / 60.0); }
        crate::test_post_reply("/api/integrations/trakt/poll", Err("offline".into()));
        rt.update(|s, _| s.integration_action("trakt", "poll"));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert_eq!(rt.state.integration_pending.as_ref().and_then(|p| p["code"].as_str()), Some("ABCD-1234"), "a failed poll keeps the code waiting");
        assert_eq!(rt.state.integration_poll_at, 15.0, "and waits its interval before asking again");
        assert_eq!(rt.state.integration_note.as_deref(), Some("offline"));
        crate::test_post_reply("/api/integrations/trakt/poll", Ok(serde_json::json!({ "error": "No Trakt sign-in is waiting." })));
        // This runtime has no app poll to advance the clock between replies.
        rt.update(|s, _| { s.clock = 15.0; s.integration_action("trakt", "poll"); });
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.integration_pending.is_none(), "a refused poll ends the wait");
        assert_eq!(rt.state.integration_poll_at, 20.0, "moving past the interval as the code clears");
        assert_eq!(rt.state.integration_note.as_deref(), Some("No Trakt sign-in is waiting."), "core's own refusal is shown");
        crate::test_post_reply("/api/integrations/trakt/start", Ok(serde_json::json!({ "error": "Trakt isn't set up in this build." })));
        rt.update(|s, _| s.integration_action("trakt", "start"));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert_eq!(rt.state.integration_note.as_deref(), Some("Trakt isn't set up in this build."), "a refused start says why in core's words");
    }
}
