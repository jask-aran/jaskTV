//! jaskTV in Rune: the desktop app's screens (glass sidebar with Keep watching, Movies and Shows homes, Library,
//! search, title pages, the player) drawn by Rune's GPU renderer, from the jaskTV server's /api. The same code runs
//! natively on Windows and in the browser.

mod icons;
mod model;
mod net;
pub mod prefs;
#[cfg(windows)]
mod video;
#[cfg(windows)]
mod disk_cache;
#[cfg(engine)]
mod backend;
#[cfg(target_os = "android")]
mod mpv;
#[cfg(target_os = "android")]
pub mod android;
mod ui;
mod smtc;
mod components;
#[cfg(engine)]
mod devices;

use std::cell::RefCell;
use std::collections::HashMap;

use rune::{App, AppHandle, AppSpec, Image, ImageCache, KeyEvent, Player, TextEdit, Titlebar, Tx, Waker};

pub use model::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dest { Home, Movies, Shows, Live, Sports, Library, Settings }

impl Dest {
    pub const ALL: [Dest; 6] = [Dest::Home, Dest::Movies, Dest::Shows, Dest::Live, Dest::Sports, Dest::Library];
    pub fn label(self) -> &'static str { match self { Dest::Home => "Home", Dest::Movies => "Movies", Dest::Shows => "Shows", Dest::Live => "Live TV", Dest::Sports => "Sports", Dest::Library => "Media server", Dest::Settings => "Settings" } }
    /// Destinations that show the Live TV pages (Sports is the guide filtered to sport).
    pub fn is_live_page(self) -> bool { matches!(self, Dest::Live | Dest::Sports) }
    fn home(self) -> Option<usize> { self.home_index() }
    pub fn home_index(self) -> Option<usize> { match self { Dest::Movies => Some(0), Dest::Shows => Some(1), _ => None } }
}

/// A title page, with what the server says about it once it arrives.
#[derive(Clone)]
pub struct Open {
    pub card: Card,
    pub page: Option<TitlePage>,
    pub season: i64,
    pub guide: Vec<GuideEpisode>,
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlayerMenu { Tracks, Speed }

pub struct Play {
    pub volume: f32,
    pub muted: bool,
    pub fill: bool,
    /// Opening a menu leaves Stream info visible if it was already open.
    pub player_menu: Option<PlayerMenu>,
    /// The stats panel (the quality badge opens it) is open.
    pub stats_open: bool,
    /// Once-a-second stream samples: the latest, the stream's own bitrate over the last minute (Mb/s), download rate.
    pub stream: StreamStats,
    /// Whether the controls showed at the last poll, so hiding them fades (a poll's commit otherwise snaps).
    pub was_shown: bool,
    /// What the last redraw showed while paused (time in quarter seconds, seconds read ahead), so a paused player
    /// redraws only when one of them changes.
    pub drawn: Option<(i64, i64)>,
    /// Keep the last paused server picture until the replacement stream is ready.
    pub previous: Option<Player>,
    pub opened: bool,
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
    pub head_buf: Vec<i16>,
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
    pub tail_buf: Vec<i16>,
    /// Tail samples already submitted for incremental fingerprint comparison.
    pub tail_sent: usize,
    /// Media PTS of `tail_buf[0]`; `tail32_from` is the same for the 32 kHz tail buffer.
    pub tail_from: f64,
    pub tail32_from: f64,
    pub tail_active: bool,
    pub tail_done: bool,
    pub tap32_from: u64,
    pub head32_buf: Vec<i16>,
    pub tail32_buf: Vec<i16>,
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
    pub intro_ref: Vec<u32>,
    pub credits_ref: Vec<u32>,
    pub head_prints: Vec<u32>,
    pub head_carry: Vec<i16>,
    pub tail_prints: Vec<u32>,
    pub tail_carry: Vec<i16>,
    pub match_tried_head: usize,
    pub match_tried_tail: usize,
    was_playing: bool,
    #[cfg(engine)]
    recovery_tries: u32,
    #[cfg(engine)]
    pause_after_recovery: bool,
    /// Controls show until this time (on the poll clock); moving the pointer brings them back.
    pub shown_until: f64,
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
    /// A busy exhaustion asked poll to fetch sources for auto-fallback.
    pub fallback_requested: bool,
}

impl Play {
    fn is_live(&self) -> bool { self.item.media_key.starts_with("live|") }

    /// Inside a detected credits range. Marker only, no heuristics: no marker means not in credits,
    /// however near the end we are — this is what decides an episode is finished.
    pub fn in_credits(&self, at: f64) -> bool {
        !self.is_live() && self.item.credits.is_some_and(|r| at >= r[0] && at < r[1])
    }

    fn panels_open(&self) -> bool { self.player_menu.is_some() || self.stats_open }

    fn close_panels(&mut self) {
        self.player_menu = None;
        self.stats_open = false;
    }

    #[cfg(engine)]
    fn toggle_menu(&mut self, menu: PlayerMenu) {
        self.player_menu = (self.player_menu != Some(menu)).then_some(menu);
    }

    pub fn time(&self) -> f64 {
        #[cfg(engine)]
        if let Some(v) = &self.video { return v.time(); }
        if self.error.is_some() { return self.checkpoint; }
        self.offset + self.player.as_ref().map(|p| p.time()).unwrap_or(0.0)
    }
    /// The controls show while paused, for 3 s after the pointer moves, and while scrubbing or a menu is open.
    pub fn controls_shown(&self, clock: f64, playing: bool) -> bool {
        !playing || clock < self.shown_until || self.scrub.is_some() || self.panels_open()
    }

    pub fn playing(&self) -> bool {
        #[cfg(engine)]
        if let Some(v) = &self.video { return v.playing(); }
        self.player.as_ref().is_some_and(|p| p.is_playing())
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
    pub fn adjust_volume(&mut self, delta: Option<f32>) {
        if let Some(by) = delta {
            self.volume = (self.volume + by).clamp(0.0, 2.0);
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
    pub fn loading(&self) -> bool {
        #[cfg(engine)]
        if let Some(v) = &self.video { return !self.opened && v.loading(); }
        !self.opened && self.player.as_ref().is_none_or(|pl| matches!(pl.state(), rune::PlayerState::Loading))
    }
}

/// Whether the core this app runs is in the account, from its /health: the sign-in screen shows until it is.
#[derive(Clone, Default, serde::Deserialize, PartialEq)]
pub struct Account {
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub pairing: Option<Pairing>,
}

/// Signing in from the phone, as a TV does: the code to enter (or the QR to scan) and what the phone should show.
#[derive(Clone, Default, serde::Deserialize, PartialEq)]
pub struct Pairing {
    pub code: String,
    pub fingerprint: String,
    /// The QR code, one string per row, '1' for a dark module.
    #[serde(default)]
    pub qr: Vec<String>,
}

pub struct State {
    live: ui::live::Guide,
    #[cfg(engine)]
    pub(crate) devices: devices::Devices,
    pub handle: AppHandle<State>,
    /// Core's sign-in: None until it answers.
    pub account: Option<Account>,
    pub account_at: f64,
    pub email: TextEdit,
    pub password: TextEdit,
    pub sign_in_note: Option<String>,
    pub signing_in: bool,
    /// The sign-in page was opened on purpose (welcome / Settings); signing in is optional, never a gate.
    pub show_sign_in: bool,
    /// The playlists core holds, for Settings (once asked).
    pub playlists: Option<Vec<model::PlaylistRow>>,
    pub playlist_note: Option<String>,
    pub adding_playlist: bool,
    /// Add-playlist form: 0 Xtream, 1 M3U, 2 Stalker.
    pub pl_kind: u8,
    pub pl_name: TextEdit,
    pub pl_url: TextEdit,
    pub pl_user: TextEdit,
    pub pl_pass: TextEdit,
    pub pl_mac: TextEdit,
    pub tmdb_key_edit: TextEdit,
    pub pair_code_edit: TextEdit,
    /// "••••1234" of the TMDB key core holds, when one is set.
    pub tmdb_hint: Option<String>,
    pub omdb_key_edit: TextEdit,
    /// "••••1234" of the OMDB key core holds, when one is set.
    pub omdb_hint: Option<String>,
    /// Last /health reply from the connected core (embedded or hand-entered server), for the Server page.
    pub server_health: Option<serde_json::Value>,
    pub server_addr_edit: TextEdit,
    pub server_secret_edit: TextEdit,
    pub account_note: Option<String>,
    /// The enrolled settings as core last held them (applied at load): a local change enrols only
    /// what differs from this, so untouched keys never overwrite a newer account value.
    pub enrolled_cache: Option<serde_json::Map<String, serde_json::Value>>,
    pub dest: Dest,
    pub query: TextEdit,
    pub searched: String,
    pub results: Option<Vec<Card>>,
    /// Search result filters: scope 0 all / 1 your server / 2 playlists; type 0 all / 1 movies / 2 shows.
    pub search_scope: u8,
    pub search_type: u8,
    pub homes: [Option<Home>; 2],
    pub library: Option<Library>,
    server_owned: Option<Vec<Card>>,
    owned_request: u64,
    pub watching: Vec<Watching>,
    pub watchlist_pending: bool,
    resume_on_start: Option<(Playing, bool)>,
    library_request: u64,
    pub watchlist_note: Option<String>,
    pub watching_note: Option<String>,
    pub imdb_scores: HashMap<String, Option<String>>,
    pub removing_watching: bool,
    pub server: ServerState,
    server_due: f64,
    server_request: u64,
    pub server_hover: bool,
    pub matching: Option<model::MatchingSummary>,
    pub open: Vec<Open>,
    hover: Option<(f64, Card)>,
    // A missing page here means the request is in flight. Positions expire with the entry.
    titles: std::collections::VecDeque<(f64, Open)>,
    pub hero: [usize; 2],
    pub hero_at: f64,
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
    /// Same guard for the player's Episodes popover (bumped on retarget/close/new play).
    episodes_gen: u64,
    /// Which sources the dialog shows: 0 all, 1 your server, 2 playlists, 3 torrents.
    pub source_filter: u8,
    /// What the last Save said, for a moment.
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
    pub images: Images,
    pub clock: f64,
    pub waker: Option<Waker>,
    pub fullscreen: bool,
    /// The sleep timer: when (on `clock`) playback pauses, and how many minutes it was set for.
    pub sleep: Option<(f64, u32)>,
    /// Library filters: 0 all, 1 films, 2 shows; a genre; 0 recently added, 1 A–Z, 2 newest, 3 top rated (the same
    /// genre and sort serve the homes' "On your server" grids).
    pub lib_type: u8,
    /// Sort and genre per (destination, scope) slot: movies scopes 0-2, shows 3-5, library 6.
    /// Each scope keeps its own (proposal Phase 1: independent browse state per scope).
    pub sorts: [u8; 7],
    pub genres: [Option<String>; 7],
    /// Saved page scroll per slot (same indexing), restored on returning to a destination/scope.
    pub page_scroll: [f32; 7],
    prev_open_len: usize,
    /// Movies and Shows catalogue scope: 0 all (the home landing), 1 your server.
    /// (The old Playlists scope — the provider's entire catalogue in one grid — was removed as useless.)
    pub scope: [u8; 2],
    /// The open dropdown ("sort", "genre", "playlist").
    pub menu: Option<&'static str>,
    /// The ambient background: the art it's tinted from, the waves' clock and their four inks.
    pub art: Option<String>,
    pub accents: HashMap<String, [f32; 3]>,
    /// TV focus memory: the card last focused in each row (by row key), and the row focus last left.
    pub row_focus: HashMap<String, String>,
    pub row_left: Option<String>,
    /// The PIN pad, while it's open.
    pub(crate) pin_entry: Option<ui::PinEntry>,
    /// The parental controls were unlocked with the PIN this session.
    pub parental_ok: bool,
    /// The on-screen keyboard for search on a TV.
    pub tv_keys: bool,
    pub waves_time: rune::Live<f32>,
    /// The waves move until this time (seconds on `clock`), then rest so an idle window draws nothing.
    pub waves_until: f64,
    waves_last: f64,
    pub inks: [rune::Live<[f32; 4]>; 4],
    /// The UI's size, from the screen's width like the desktop app (1 to 1.4).
    pub zoom: f32,
    /// The size that fits the screen (what `zoom` is when the Interface size setting is Automatic).
    pub fit_zoom: f32,
    pub prefs: prefs::Prefs,
}

/// Posters and backdrops by URL: fetched once each (natively from the server's /img cache), decoded by Rune.
pub struct Images {
    cache: Option<ImageCache>,
    slots: RefCell<HashMap<String, Option<Image>>>,
}

impl Images {
    /// The image at `url` when it's loaded; asks for it the first time.
    pub fn get(&self, handle: &AppHandle<State>, url: &str) -> Option<Image> {
        self.request(handle, url, false)
    }

    fn loaded(&self, url: &str) -> Option<Image> {
        self.slots.borrow().get(url).cloned().flatten()
    }

    fn request(&self, handle: &AppHandle<State>, url: &str, ahead: bool) -> Option<Image> {
        if let Some(slot) = self.slots.borrow().get(url) {
            #[cfg(not(target_arch = "wasm32"))]
            if slot.is_none() && !ahead { net::promote(url); }
            return slot.clone();
        }
        let cache = self.cache.as_ref()?;
        #[cfg(target_arch = "wasm32")]
        {
            let image = cache.url(url, 0.0, 2.0);
            self.slots.borrow_mut().insert(url.to_string(), Some(image.clone()));
            let _ = (handle, ahead);
            return Some(image);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = cache;
            self.slots.borrow_mut().insert(url.to_string(), None);
            let key = url.to_string();
            net::image_bytes(handle, url.to_string(), ahead, move |s, bytes| {
                if let (Some(bytes), Some(cache)) = (bytes, s.images.cache.as_ref()) {
                    let image = cache.load(bytes);
                    s.images.slots.borrow_mut().insert(key, Some(image));
                }
            });
            None
        }
    }
}

impl State {
    pub fn signed_in(&self) -> bool { self.account.as_ref().is_none_or(|a| a.account != "signing_in") }

    /// Core is actually in the account (sync engaged). Signing in is optional: everything loads without it,
    /// on local playlists and local records.
    pub fn in_account(&self) -> bool { self.account.as_ref().is_some_and(|a| a.account != "signing_in") }

    /// The one-time welcome: nothing configured yet (no playlists, no account, no hand-entered server).
    pub fn welcome_shown(&self) -> bool {
        !self.prefs.welcomed && self.account.is_some() && !self.in_account()
            && self.playlists.as_ref().is_some_and(|p| p.is_empty()) && self.prefs.server_base.is_empty()
    }

    fn mark_welcomed(&mut self) {
        if !self.prefs.welcomed { self.prefs.welcomed = true; self.prefs.save(); }
    }

    pub fn open_sign_in(&mut self) { self.mark_welcomed(); self.show_sign_in = true; }

    pub fn sign_out(&mut self) {
        net::post_then(&self.handle, "/account/logout", "{}".to_string(), |s: &mut State, r, _| {
            match r {
                Ok(v) if v["ok"] == true => {
                    s.account = None;
                    s.account_note = None;
                    s.check_account();
                    s.load_playlists();
                    s.load_settings_keys();
                }
                Ok(v) => s.account_note = Some(v["error"].as_str().unwrap_or("Couldn't sign out").to_string()),
                Err(e) => s.account_note = Some(format!("Couldn't sign out ({e})")),
            }
        });
    }

    pub fn load_playlists(&mut self) {
        net::get(&self.handle, "/api/playlists", |s: &mut State, r: Result<Vec<model::PlaylistRow>, String>, _| {
            if let Ok(rows) = r { s.playlists = Some(rows); }
        });
    }

    pub fn load_settings_keys(&mut self) {
        net::get(&self.handle, "/api/settings", |s: &mut State, r: Result<serde_json::Value, String>, _| {
            if let Ok(v) = r {
                s.tmdb_hint = (v["tmdbKey"]["set"] == true)
                    .then(|| format!("••••{}", v["tmdbKey"]["last4"].as_str().unwrap_or("")));
                s.omdb_hint = (v["omdbKey"]["set"] == true)
                    .then(|| format!("••••{}", v["omdbKey"]["last4"].as_str().unwrap_or("")));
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
                let values = v["values"].clone();
                s.apply_enrolled(&values);
                // Anything core doesn't hold yet (this device's prefs, never enrolled) enrols now:
                // pending local records signed out, account records when signed in.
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

    /// The personal settings this device enrols into sync, as st records ("desktop." = this kind of
    /// device, so they never fight a phone's or TV's). PIN and hidden categories use the app's keys
    /// and hash, so they carry across kinds; the session unlock itself never enrols.
    fn enrolled_map(&self) -> serde_json::Map<String, serde_json::Value> {
        let p = &self.prefs;
        let mut m = serde_json::Map::new();
        m.insert("desktop.uiScale".into(), if p.size == 0 { serde_json::json!("auto") } else { serde_json::json!(format!("{}", p.size as f64 / 100.0)) });
        m.insert("desktop.glass".into(), serde_json::json!(["clear", "frosted", "solid"][p.glass.min(2) as usize]));
        m.insert("desktop.subtitles".into(), serde_json::json!(p.subtitles));
        m.insert("desktop.sourceHeight".into(), serde_json::json!(p.source_height));
        m.insert("desktop.audioLanguage".into(), serde_json::json!(p.audio_language));
        m.insert("pinHash".into(), if p.pin.is_empty() { serde_json::Value::Null } else { serde_json::json!(p.pin) });
        m.insert("hiddenCategories".into(), serde_json::json!(p.hidden));
        m
    }

    /// Sends the enrolled settings that differ from what core holds (one st record each; core queues
    /// them locally while signed out and seeds the account on sign-in).
    fn enrol_prefs(&mut self) {
        let now = self.enrolled_map();
        let mut diff = serde_json::Map::new();
        for (k, v) in &now {
            if self.enrolled_cache.as_ref().and_then(|c| c.get(k)) != Some(v) { diff.insert(k.clone(), v.clone()); }
        }
        if diff.is_empty() { return; }
        self.enrolled_cache = Some(now);
        net::post("/api/settings", serde_json::Value::Object(diff).to_string());
    }

    /// Applies the enrolled settings core holds (account or local-pending) into this device's prefs.
    /// The cache becomes exactly what core held, so a later local change enrols only its own diff.
    fn apply_enrolled(&mut self, values: &serde_json::Value) {
        let Some(obj) = values.as_object() else { return };
        const KEYS: [&str; 7] = ["desktop.uiScale", "desktop.glass", "desktop.subtitles", "desktop.sourceHeight", "desktop.audioLanguage", "pinHash", "hiddenCategories"];
        let cache: serde_json::Map<String, serde_json::Value> =
            obj.iter().filter(|(k, _)| KEYS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        let mut changed = false;
        {
            let p = &mut self.prefs;
            if let Some(s) = obj.get("desktop.uiScale").and_then(serde_json::Value::as_str) {
                let size = if s == "auto" { 0 } else { s.parse::<f64>().map(|v| (v * 100.0).round() as u32).unwrap_or(p.size) };
                if size != p.size { p.size = size; changed = true; }
            }
            if let Some(s) = obj.get("desktop.glass").and_then(serde_json::Value::as_str) {
                let g = match s { "clear" | "live" => 0, "solid" => 2, _ => 1 };
                if g != p.glass { p.glass = g; changed = true; }
            }
            if let Some(n) = obj.get("desktop.subtitles").and_then(serde_json::Value::as_u64) {
                if n as u8 != p.subtitles { p.subtitles = n as u8; changed = true; }
            }
            if let Some(n) = obj.get("desktop.sourceHeight").and_then(serde_json::Value::as_u64) {
                if n as u32 != p.source_height { p.source_height = n as u32; changed = true; }
            }
            if let Some(n) = obj.get("desktop.audioLanguage").and_then(serde_json::Value::as_u64) {
                if n as u8 != p.audio_language { p.audio_language = n as u8; changed = true; }
            }
            if let Some(s) = obj.get("pinHash").and_then(serde_json::Value::as_str) {
                if s != p.pin { p.pin = s.to_string(); changed = true; }
            }
            if let Some(a) = obj.get("hiddenCategories").and_then(serde_json::Value::as_array) {
                let list: Vec<String> = a.iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect();
                if list != p.hidden { p.hidden = list; changed = true; }
            }
        }
        self.enrolled_cache = Some(cache);
        if changed { self.prefs.save(); self.apply_size(); }
    }

    pub fn add_playlist(&mut self) {
        let kind = ["XTREAM", "M3U", "STALKER"][self.pl_kind as usize];
        let mut body = serde_json::json!({ "kind": kind, "name": self.pl_name.text.trim(), "url": self.pl_url.text.trim() });
        match kind {
            "XTREAM" => { body["username"] = self.pl_user.text.trim().into(); body["password"] = self.pl_pass.text.clone().into(); }
            "STALKER" => { body["macAddress"] = self.pl_mac.text.trim().into(); }
            _ => {}
        }
        net::post_then(&self.handle, "/api/playlists/add", body.to_string(), |s: &mut State, r, _| {
            match r {
                Ok(v) if v["ok"] == true => {
                    s.pl_name = TextEdit::new(""); s.pl_url = TextEdit::new(""); s.pl_user = TextEdit::new("");
                    s.pl_pass = TextEdit::new("").secure(); s.pl_mac = TextEdit::new("");
                    s.adding_playlist = false;
                    s.playlist_note = Some("Playlist added — its lists are loading.".into());
                    s.mark_welcomed();
                    s.load_playlists();
                    s.load_home(0); s.load_home(1);
                }
                Ok(v) => s.playlist_note = Some(v["error"].as_str().unwrap_or("Couldn't add that playlist").to_string()),
                Err(e) => s.playlist_note = Some(format!("Couldn't add that playlist ({e})")),
            }
        });
    }

    pub fn set_playlist_enabled(&mut self, uid: String, enabled: bool) {
        let body = serde_json::json!({ "enabled": enabled }).to_string();
        net::post_then(&self.handle, &format!("/api/playlists/{}/enabled", enc(&uid)), body, |s: &mut State, _, _| s.load_playlists());
    }

    pub fn remove_playlist(&mut self, uid: String) {
        net::post_then(&self.handle, &format!("/api/playlists/{}/remove", enc(&uid)), "{}".to_string(), |s: &mut State, _, _| {
            s.load_playlists();
            s.load_home(0); s.load_home(1); s.load_library();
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
            self.account_note = Some("Enter the server address and the pairing code it is showing.".into());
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
                        s.account_note = Some("The server answered but gave no token or mesh key.".into());
                        return;
                    }
                    let mbody = serde_json::json!({ "key": mesh }).to_string();
                    net::post_then(&s.handle, "/api/pair-mesh", mbody, move |s, _, _| {
                        s.set_manual_server(base.clone(), token);
                        s.pair_code_edit = TextEdit::new("");
                        s.account_note = Some(format!("Paired with {}.", v["name"].as_str().unwrap_or("your server")));
                    });
                }
                Err(e) => s.account_note = Some(format!("Couldn't pair ({e})")),
            }
        });
    }


    pub fn save_tmdb_key(&mut self) {
        let key = self.tmdb_key_edit.text.trim().to_string();
        let body = serde_json::json!({ "tmdbKey": &key }).to_string();
        net::post_then(&self.handle, "/api/settings", body, move |s: &mut State, r, _| {
            match r {
                Ok(_) => {
                    s.prefs.tmdb_key = key.clone();
                    s.prefs.save();
                    s.tmdb_key_edit = TextEdit::new("").secure();
                    s.account_note = Some("TMDB key saved.".into());
                    s.load_settings_keys();
                    s.load_home(0); s.load_home(1);
                }
                Err(e) => s.account_note = Some(format!("Couldn't save the key ({e})")),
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
                    s.prefs.save();
                    s.omdb_key_edit = TextEdit::new("").secure();
                    s.account_note = Some("OMDB key saved.".into());
                    s.load_settings_keys();
                }
                Err(e) => s.account_note = Some(format!("Couldn't save the key ({e})")),
            }
        });
    }

    /// Points the app at a hand-entered server (or back at the embedded core, with an empty address).
    pub fn set_manual_server(&mut self, address: String, secret: String) {
        self.prefs.server_base = address.trim().trim_end_matches('/').to_string();
        self.prefs.server_secret = secret.trim().to_string();
        self.prefs.save();
        net::set_manual(self.prefs.server_base.clone(), self.prefs.server_secret.clone());
        self.mark_welcomed();
        self.reload_all();
    }

    fn reload_all(&mut self) {
        self.account = None;
        self.account_at = -10.0;
        self.server = ServerState::Checking;
        self.server_due = 0.0;
        self.homes = [None, None];
        self.library = None;
        self.server_owned = None;
        self.watching = vec![];
        self.load_home(0);
        self.load_home(1);
        self.load_owned();
        self.load_library();
        self.load_playlists();
        self.load_settings_keys();
        self.check_account();
    }

    /// Asks core whether it's in the account; once it joins, Home loads.
    fn check_account(&mut self) {
        net::get(&self.handle, "/health", |s: &mut State, r: Result<Account, String>, _| {
            let Ok(a) = r else { return };
            let joined = !s.signed_in() && a.account != "signing_in";
            if s.account.as_ref() != Some(&a) { s.account = Some(a); }
            if !s.signed_in() {
                s.server_request += 1;
                s.server = ServerState::Checking;
                s.server_hover = false;
            }
            if !s.signed_in() { s.live = Default::default(); }
            if joined { s.sign_in_note = None; s.show_sign_in = false; s.load_home(0); s.load_home(1); s.load_library(); s.load_owned(); s.load_playlists(); s.load_settings_keys(); }
            if s.signed_in() && (joined || s.server_due == 0.0) { s.check_servers(); }
        });
    }

    /// Signs core in with the account's email and password.
    pub fn sign_in(&mut self) {
        let (email, password) = (self.email.text.trim().to_string(), self.password.text.clone());
        if email.is_empty() || password.is_empty() { self.sign_in_note = Some("Enter your email and password".into()); return; }
        self.signing_in = true;
        self.sign_in_note = None;
        net::post_then(&self.handle, "/account/login", serde_json::json!({ "email": email, "password": password }).to_string(), |s: &mut State, r, _| {
            s.signing_in = false;
            match r {
                Ok(v) if v["ok"] == true => { s.password = TextEdit::new("").secure(); s.show_sign_in = false; s.check_account(); }
                Ok(v) => s.sign_in_note = Some(v["error"].as_str().unwrap_or("Couldn't sign in").to_string()),
                Err(e) => s.sign_in_note = Some(format!("Couldn't sign in ({e})")),
            }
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
                Ok(rows) => rows.into_iter().find(|r| r.reachable)
                    .map(ServerState::Connected).unwrap_or(ServerState::Offline),
                Err(_) => ServerState::Unavailable,
            };
            if matches!(&s.server, ServerState::Connected(_)) && (s.dest == Dest::Library || (0..2).any(|i| s.server_media_pending(i))) {
                s.load_owned();
                s.load_library();
            }
            s.server_due = tx.clock() + 30.0;
            tx.wake_at_key(rune::WakeKey::new(0x53525652), s.server_due);
        });
    }

    fn load_home(&mut self, i: usize) {
        let kind = if i == 1 { "shows" } else { "movies" };
        net::get(&self.handle, &format!("/api/home/{kind}"), move |s: &mut State, r: Result<Home, String>, _| match r {
            Ok(h) => {
                if s.homes[i].as_ref() != Some(&h) {
                    let ahead = s.dest.home() != Some(i);
                    if let Some(card) = h.featured.first() { s.warm_art(card, None, ahead); }
                    if let Some(shelf) = h.shelves.first() { s.warm_shelf(shelf); }
                    s.homes[i] = Some(h);
                }
            }
            Err(e) => eprintln!("home: {e}"),
        });
    }

    /// The Library response carries the media-server catalogue independently of Home. On
    /// startup it often arrives later than the IPTV shelves, so never freeze the server view
    /// at the earlier Home snapshot.
    /// Whether any media-server catalogue is available (for greying the Media server destination).
    pub fn library_available(&self) -> bool {
        !self.owned_cards(0).is_empty() || !self.owned_cards(1).is_empty()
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

    pub fn cur_sort(&self) -> u8 { self.sorts[self.filter_slot()] }

    pub fn cur_genre(&self) -> Option<&str> { self.genres[self.filter_slot()].as_deref() }

    pub fn load_owned(&mut self) {
        self.owned_request += 1;
        let request = self.owned_request;
        net::get(&self.handle, "/api/owned", move |s: &mut State, result: Result<Vec<Card>, String>, _| {
            if s.owned_request == request {
                if let Ok(cards) = result { s.server_owned = Some(cards); }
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
                #[cfg(not(target_arch = "wasm32"))]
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

    pub fn load_library(&mut self) {
        self.library_request += 1;
        let request = self.library_request;
        net::get(&self.handle, &format!("/api/library?{}", self.source_query()), move |s: &mut State, r: Result<Library, String>, _| {
            if s.library_request != request { return; }
            if let Ok(l) = r {
                s.watching = l.watching.clone();
                s.library = Some(l);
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

    pub fn watchlisted(&self, card: &Card) -> bool {
        card.tmdb.is_some() && self.library.as_ref().is_some_and(|lib| lib.watchlist.iter()
            .any(|c| c.tmdb == card.tmdb && c.show == card.show))
    }

    pub fn toggle_watchlist(&mut self, card: Card) {
        if self.watchlist_pending || self.library.is_none() { return; }
        let Some(id) = card.tmdb else { return };
        let saved = !self.watchlisted(&card);
        self.watchlist_pending = true;
        self.watchlist_note = None;
        net::post_then(&self.handle, "/api/watchlist", serde_json::json!({"tmdb": id, "show": card.show, "saved": saved}).to_string(),
            |s, result, _| {
                s.watchlist_pending = false;
                match result.and_then(|v| serde_json::from_value::<Vec<Card>>(v["watchlist"].clone()).map_err(|e| e.to_string())) {
                    Ok(cards) => {
                        s.library_request += 1;
                        if let Some(lib) = &mut s.library { lib.watchlist = cards; }
                    }
                    Err(e) => { eprintln!("watchlist: {e}"); s.watchlist_note = Some("Couldn't update Watchlist. Try again.".into()); }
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
                }
                Err(e) => {
                    eprintln!("continue watching: {e}");
                    s.watching_note = Some("Couldn't remove title. Try again.".into());
                }
            }
        });
    }

    /// Something visible changed: the background drifts for a few seconds, then comes to rest.
    pub fn stir(&mut self, tx: &mut Tx) {
        self.waves_until = self.clock + 8.0;
        tx.wake_after(std::time::Duration::from_millis(16));
    }

    /// Changes a setting, saves it and applies it.
    pub fn set_prefs(&mut self, change: impl FnOnce(&mut prefs::Prefs), tx: &mut Tx) {
        change(&mut self.prefs);
        self.prefs.save();
        self.apply_size();
        self.enrol_prefs();
        self.stir(tx);
    }

    pub fn apply_size(&mut self) {
        self.zoom = if self.prefs.size == 0 { self.fit_zoom } else { self.prefs.size as f32 / 100.0 };
    }

    /// The background's mode: off, clock (Rune's frame clock) or live (a 30 Hz Live value). The Background setting
    /// picks it; `JASKTV_WAVES` overrides it, for measuring.
    pub fn waves_mode(&self) -> &'static str {
        match ui::waves_env() { Some(m) => m, None => match self.prefs.background { 2 => "off", 1 => "still", _ => "live" } }
    }

    pub fn select(&mut self, d: Dest, tx: &mut Tx) {
        self.stir(tx);
        tx.instant();
        let was = self.dest;
        self.dest = d;
        self.live.close_picker();
        if d == Dest::Sports { self.live.show_sports(); }
        // Leaving Sports (to Live or anywhere else) exits its guide page; so does leaving
        // the live pages altogether — otherwise in_guide stays set and picking Live again
        // lands back in the guide instead of the Live home.
        if was == Dest::Sports && d != Dest::Sports { self.live.leave_guide(); }
        if !d.is_live_page() { self.live.leave_guide(); }
        if d.is_live_page() { self.poll_live(tx); }
        self.open.clear();
        // Search text carries between the live pages (it routes to channel search there) and
        // between the two homes (the same title search), re-routed by the next poll; anywhere
        // else it clears, as before, so Settings/Library stay reachable from a search.
        let carry = was != d && ((was.is_live_page() && d.is_live_page()) || (was.home().is_some() && d.home().is_some()));
        if !carry { self.query = TextEdit::new(""); }
        self.live.set_search(String::new());
        self.searched.clear();
        self.results = None;
        if let Some(i) = d.home() { self.load_home(i); }
        if d == Dest::Library || d == Dest::Home { self.load_library(); self.load_owned(); }
        if d == Dest::Settings { self.load_matching(); self.load_playlists(); self.load_settings_keys(); self.load_server_health(); }
        let y = self.page_scroll[self.filter_slot()];
        tx.scroll_to_y("page", y);
    }

    fn warm_shelf(&self, shelf: &Shelf) {
        let wide = shelf.style == "wide";
        for card in shelf.items.iter().take(if wide { 5 } else { 10 }) {
            if let Some(url) = ui::card_image(card, wide) {
                self.images.request(&self.handle, &url, true);
            }
        }
    }

    fn warm_art(&self, card: &Card, details: Option<&Details>, ahead: bool) {
        let backdrop = card.backdrop.as_ref().or_else(|| details?.backdrop.as_ref()).or(card.poster.as_ref());
        let logo = details.and_then(|d| d.logo.as_ref()).or(card.logo.as_ref());
        for (src, size) in [(backdrop, "w1280"), (logo, "w500")] {
            if let Some(src) = src { self.images.request(&self.handle, &net::image(src, size), ahead); }
        }
    }

    fn title(&mut self, card: Card) -> Open {
        let entry = Open { card, page: None, season: 1, guide: vec![], sources: None, person: None };
        let Some(id) = entry.card.tmdb else { return entry };
        let show = entry.card.show;
        let matches = move |o: &Open| o.card.tmdb == Some(id) && o.card.show == show;
        let stamp = self.clock;
        self.titles.retain(|(at, _)| stamp - at < 120.0);
        if let Some((_, cached)) = self.titles.iter().find(|(_, o)| matches(o)) {
            let entry = Open { card: entry.card, ..cached.clone() };
            self.warm_art(&entry.card, entry.page.as_ref().and_then(|p| p.details.as_ref()), false);
            return entry;
        }
        self.warm_art(&entry.card, None, false);
        if self.titles.len() == 64 { self.titles.pop_front(); }
        self.titles.push_back((stamp, entry.clone()));
        let kind = if show { "show" } else { "movie" };
        net::get(&self.handle, &format!("/api/title/{kind}/{id}?{}", self.source_query()), move |s, r: Result<TitlePage, String>, _| {
            let current = |(at, o): &(f64, Open)| *at == stamp && matches(o);
            let Ok(page) = r else { s.titles.retain(|item| !current(item)); return };
            let eps = page.merged();
            let season = page.continuation.as_ref().and_then(|w| w.season).or_else(|| eps.first().map(|(e, _)| e.season)).unwrap_or(1);
            if let Some((_, cached)) = s.titles.iter_mut().find(|item| current(item)) {
                cached.season = season;
                cached.page = Some(page.clone());
            }
            for o in s.open.iter_mut().filter(|o| matches(o) && o.page.is_none()) {
                o.season = season;
                o.page = Some(page.clone());
            }
            if let Some(id) = page.details.as_ref().and_then(|d| d.imdb.clone()) {
                if !s.imdb_scores.contains_key(&id) {
                    s.imdb_scores.insert(id.clone(), None);
                    net::get(&s.handle, &format!("/api/scores/{}", enc(&id)), move |s, result: Result<serde_json::Value, String>, _| {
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
            if show { s.fetch_guide(id, season); }
        });
        entry
    }

    pub fn open_card(&mut self, card: Card, tx: &mut Tx) {
        self.stir(tx);
        tx.instant();
        self.hover = None;
        let entry = self.title(card);
        self.open.push(entry);
        tx.scroll_to_y("page", 0.0);
    }

    pub fn open_ref(&mut self, r: &TitleRef, tx: &mut Tx) {
        let card = Card { key: format!("{}:{}", if r.movie { "movie" } else { "show" }, r.tmdb), title: r.title.clone(), poster: r.poster.clone(),
            year: r.year, rating: r.rating, tmdb: Some(r.tmdb), show: !r.movie, ..Default::default() };
        self.open_card(card, tx);
    }

    /// A person's page: their photo, the facts and biography TMDB has, and what they're known for.
    pub fn open_person(&mut self, p: &Person, tx: &mut Tx) {
        self.stir(tx);
        tx.instant();
        self.hover = None;
        let id = p.id;
        let card = Card { key: format!("person:{id}"), title: p.name.clone(), poster: p.photo.clone(), ..Default::default() };
        self.open.push(Open { card, page: None, season: 1, guide: vec![], sources: None, person: Some((id, None)) });
        tx.scroll_to_y("page", 0.0);
        net::get(&self.handle, &format!("/meta/tmdb/person/{id}?append_to_response=combined_credits"), move |s: &mut State, r: Result<serde_json::Value, String>, _| {
            let Ok(v) = r else { return };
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
        net::get(&self.handle, &format!("/api/season/{id}/{season}"), move |s: &mut State, r: Result<Vec<GuideEpisode>, String>, _| {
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
    fn current_art(&self) -> Option<String> {
        let pick = |c: &Card| c.poster.clone().or(c.backdrop.clone());
        if let Some(o) = self.open.last() { return pick(&o.card); }
        if let Some(r) = &self.results { return r.first().and_then(pick); }
        match self.dest {
            Dest::Movies | Dest::Shows => {
                let i = self.dest.home()?;
                if self.scope[i] == 1 { return self.owned_cards(i).iter().filter(|c| (i == 1) == c.show).find_map(pick); }
                let h = self.homes[i].as_ref()?;
                h.featured.get(self.hero[i] % h.featured.len().max(1)).and_then(pick)
            }
            Dest::Library | Dest::Home => self.watching.iter().find_map(|w| w.art.clone().or_else(|| pick(&w.card)))
                .or_else(|| self.library.as_ref().and_then(|l| l.watchlist.iter().chain(&l.owned).find_map(pick))),
            Dest::Live | Dest::Sports | Dest::Settings => None,
        }
    }

    /// Tints the background from `url`'s accent colour (worked out once per picture).
    fn tint(&mut self, url: String) {
        if let Some(a) = self.accents.get(&url) { set_inks(&self.inks, *a); return; }
        let small = net::image(&url, "w92");
        net::bytes(&self.handle, small, move |s: &mut State, bytes| {
            let accent = bytes.and_then(|b| accent_of(&b)).unwrap_or([0x3A as f32 / 255.0, 0x5A as f32 / 255.0, 0x8C as f32 / 255.0]);
            s.accents.insert(url.clone(), accent);
            if s.art.as_deref() == Some(&url) { set_inks(&s.inks, accent); }
        });
    }

    pub fn back(&mut self, tx: &mut Tx) {
        self.stir(tx);
        tx.instant();
        self.open.pop();
        tx.scroll_to_y("page", 0.0);
    }

    fn show_sources(&mut self, episode: Option<(i64, i64)>) {
        let preference = self.source_query();
        if let Some(o) = self.open.last_mut() {
            o.sources = Some(SourcesSheet { episode, expanded: false });
            let card = o.card.clone();
            let Some(tmdb) = card.tmdb else { return };
            let mut path = format!("/api/sources/{}/{tmdb}?{preference}", if card.show { "show" } else { "movie" });
            if let Some((se, ep)) = episode { path.push_str(&format!("&s={se}&e={ep}")); }
            self.sources = None;
            self.sources_gen += 1;
            self.sources_target = Some(path.clone());
            self.source_filter = 0;
            self.source_note = None;
            self.fetch_sources(&path, false);
            // Then again with Prowlarr's torrents and the playlists' file sizes (seconds the first time).
            self.fetch_sources(&path, true);
        }
    }

    /// Asks for the open dialog's sources; `full` adds torrents and sizes. A late answer for another title is dropped.
    pub fn fetch_sources(&mut self, path: &str, full: bool) {
        self.sources_at = self.clock;
        let asked = path.to_string();
        let generation = self.sources_gen;
        let target = if full { format!("{path}{}torrents=1", if path.contains('?') { "&" } else { "?" }) } else { path.to_string() };
        net::get(&self.handle, &target, move |s: &mut State, r: Result<model::Sources, String>, _| {
            // Stale: the popover was retargeted or closed, or a new play began, since this was asked.
            if generation != s.sources_gen || s.sources_target.as_deref() != Some(asked.as_str()) { return; }
            let Ok(list) = r else {
                // A failed ask for the current target: don't leave a fallback hanging on it.
                if s.fallback_pending && s.play.as_ref().is_some_and(|p| s.fallback_for.as_deref() == Some(p.item.media_key.as_str())) {
                    s.fallback_pending = false;
                    s.fallback_for = None;
                }
                return;
            };
            let open = s.open.last().is_some_and(|o| o.sources.is_some()) || s.player_sources || s.fallback_pending;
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
            // What each file is: the server probes them (a second or two each, kept), the first dozen not torrents.
            let keys: Vec<String> = list.sources.iter().filter(|x| x.origin != "torrent" && x.probe.is_none())
                .map(|x| x.key.clone()).take(12).collect();
            for key in keys {
                if s.probes.contains_key(&key) { continue; }
                s.probes.insert(key.clone(), None);
                net::get(&s.handle, &format!("/api/probe?k={}", enc(&key)), move |s: &mut State, r: Result<model::Probe, String>, _| {
                    if let Ok(p) = r { s.probes.insert(key, Some(p)); }
                });
            }
            s.sources = Some((asked, list));
            if s.fallback_pending { s.try_fallback_switch(); }
        });
    }

    /// Has the server save a source into its library; the dialog shows its progress.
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
            "season": episode.map(|e| e.0), "episode": episode.map(|e| e.1), "version": src.version }).to_string();
        self.source_note = Some("Asking the server…".into());
        net::post_then(&self.handle, "/api/save", body, |s: &mut State, r, _| {
            s.source_note = Some(match r { Ok(v) if v["ok"] == true => "Saving to your server. It plays from there when it's done.".into(),
                Ok(v) => v["error"].as_str().unwrap_or("The server couldn't save that.").to_string(), Err(_) => "The server couldn't save that.".into() });
            if let Some((path, _)) = s.sources.clone() { s.fetch_sources(&path, false); }
        });
    }

    fn dismiss_sources(&mut self) {
        if let Some(o) = self.open.last_mut() { o.sources = None; }
        self.reset_player_popovers();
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
        net::get(&self.handle, &path, move |s: &mut State, r: Result<model::TitlePage, String>, _| {
            // Stale: popover closed/retargeted, or playback moved to another show/title.
            if generation != s.episodes_gen || !s.player_episodes { return; }
            if !s.play.as_ref().is_some_and(|p| p.item.tmdb == Some(tmdb) && p.item.show) { return; }
            if let Ok(page) = r { s.player_title = Some(page); }
        });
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
        self.source_note = None;
        let path = self.sources_path(tmdb, show, ep);
        self.sources_target = Some(path.clone());
        self.fetch_sources(&path, false);
        self.fetch_sources(&path, true);
    }

    /// Switches playback to another source of the same title, at the current checkpoint.
    pub fn switch_source(&mut self, mut item: Playing) {
        let Some(mut old) = self.play.take() else { return };
        update_checkpoint(&mut old);
        let at_ms = (old.checkpoint * 1000.0) as i64;
        let mut tried = std::mem::take(&mut old.tried_sources);
        tried.push(old.item.media_key.clone());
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
        if let Some(p) = &mut self.play { p.tried_sources = tried; }
        // No open delay needed here: the new backend's open thread waits for the old backend's
        // jp_close (provider slot released) before connecting — see LAST_JP_CLOSE in video.rs.
    }

    /// After a busy exhaustion fetched the sources: switch to the best untried non-torrent copy.
    /// Only for the exact play that asked (its media key); the pending state is cleared on
    /// every path out, so a failed or stale fallback never lingers into the next play.
    fn try_fallback_switch(&mut self) {
        let Some(p) = &self.play else { self.fallback_pending = false; self.fallback_for = None; return };
        if self.fallback_for.as_deref() != Some(p.item.media_key.as_str()) {
            self.fallback_pending = false;
            self.fallback_for = None;
            return;
        }
        self.fallback_pending = false;
        self.fallback_for = None;
        if p.error.is_none() || p.item.tmdb.is_none() { return; }
        let Some((_, list)) = &self.sources else { return };
        let current = p.item.media_key.clone();
        let tried: Vec<String> = p.tried_sources.clone();
        let Some(src) = list.sources.iter().find(|x| x.key != current && x.origin != "torrent" && !tried.contains(&x.key)) else { return };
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

    pub fn play(&mut self, mut item: Playing, mut queue: Vec<Playing>) {
        #[cfg(engine)]
        devices::playback_changed(self);
        if let Some(mut old) = self.play.take() {
            save_position(&self.handle, &mut old, true);
            #[cfg(engine)]
            flush_tap(&mut old);
            if let Some(player) = old.player { player.pause(); }
        }
        self.reset_player_popovers();
        self.stamp_play_identity(&mut item, &mut queue);
        let start = item.start.filter(|ms| *ms > 5_000).map(|ms| ms as f64 / 1000.0).unwrap_or(0.0);
        #[cfg(engine)]
        let video = backend::open(net::url(&format!("/api/direct?k={}", enc(&item.media_key))), start, self.waker.clone(), self.prefs.clone(), std::time::Duration::ZERO);
        self.play = Some(Play {
            player: None, previous: None, opened: false, item, queue, offset: start, duration: 0.0,
            saved_at: self.clock, checkpoint: start, last_saved: None, was_playing: false,
            tap_gen: u32::MAX, tap_pts: -1.0, tap_from: 0, head_buf: vec![], head_from: 0.0, head32_from: 0.0, head_done: start >= 30.0, head_uploaded: false, head_sent: 0,
            tail_buf: vec![], tail_sent: 0, tail_from: 0.0, tail32_from: 0.0, tail_active: false, tail_done: false, skips_checked_at: 0.0, intro_provisional: false, credits_provisional: false,
            tap32_from: 0, head32_buf: vec![], tail32_buf: vec![], pcm_head_done: start >= 30.0, pcm_head_uploaded: false, pcm_tail_done: false, pcm_head_sent: 0, pcm_tail_sent: 0,
            intro_ref: vec![], credits_ref: vec![], head_prints: vec![], head_carry: vec![],
            tail_prints: vec![], tail_carry: vec![], match_tried_head: 0, match_tried_tail: 0,
            #[cfg(engine)]
            recovery_tries: 0,
            #[cfg(engine)]
            pause_after_recovery: false,
            shown_until: self.clock + 3.0, scrub: None, hover_at: None, error: None, retry_requested: false, retry_at: 0.0,
            volume: self.prefs.volume, muted: false, fill: self.prefs.fill, player_menu: None, stats_open: false, stream: StreamStats::default(), was_shown: true, drawn: None,
            #[cfg(engine)]
            video: Some(video),
            #[cfg(engine)]
            busy_tries: 0,
            tried_sources: vec![], fallback_requested: false,
        });
        #[cfg(not(engine))]
        if self.play.as_ref().is_some_and(Play::is_live) {
            let p = self.play.as_mut().unwrap();
            let player = Player::url(net::url(&format!("/api/direct?k={}", enc(&p.item.media_key))));
            if let Some(w) = self.waker.clone() { player.set_waker(w); }
            player.play();
            p.player = Some(player);
        } else { self.fall_back(start); }
    }

    pub fn retry_playback(&mut self) {
        let Some(p) = &mut self.play else { return };
        let at = if p.is_live() { 0.0 } else { p.checkpoint };
        p.error = None;
        p.opened = false;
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
            p.video = Some(backend::open(net::url(&format!("/api/direct?k={}", enc(&p.item.media_key))), at,
                self.waker.clone(), self.prefs.clone(), std::time::Duration::ZERO));
            p.apply_volume();
        }
        #[cfg(not(engine))]
        self.fall_back(at);
    }

    fn fall_back(&mut self, at: f64) {
        let Some(p) = &mut self.play else { return };
        #[cfg(engine)]
        { flush_tap(p); reset_tap(p); p.video = None; }
        p.close_panels();
        let key = p.item.media_key.clone();
        net::get(&self.handle, &format!("/api/probe?k={}", enc(&key)), move |s: &mut State, r: Result<Probe, String>, _| {
            let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key) else { return };
            match r {
                Ok(probe) => {
                    p.duration = probe.duration;
                    s.seek_to(at);
                }
                Err(_) => p.error = Some("The server couldn't open this.".into()),
            }
        });
    }

    pub fn seek_to(&mut self, at: f64) {
        let waker = self.waker.clone();
        let Some(p) = &mut self.play else { return };
        if p.is_live() { return; }
        let at = if p.duration > 0.0 { at.clamp(0.0, (p.duration - 2.0).max(0.0)) } else { at.max(0.0) };
        // Flush the segment being left now, not only when poll notices the new tap generation:
        // a stop/switch before that poll must not lose (or mix) the pre-seek audio. Enqueue
        // only — the generation branch decides the next segment's capture from here.
        #[cfg(engine)]
        enqueue_tap_segments(p, true);
        #[cfg(engine)]
        if let Some(v) = &p.video { v.seek(at); return; }
        if let Some(old) = p.player.take() {
            old.pause();
            if matches!(old.state(), rune::PlayerState::Playing | rune::PlayerState::Ready) {
                p.previous = Some(old);
                p.opened = true;
            }
        }
        let player = Player::url(net::url(&format!("/api/stream?k={}&t={at:.1}", enc(&p.item.media_key))));
        if let Some(w) = waker { player.set_waker(w); }
        player.set_volume(p.volume);
        player.set_muted(p.muted);
        player.play();
        p.player = Some(player);
        p.offset = at;
        p.error = None;
    }

    /// Leaves the player, and full screen with it: the window's frame (caption buttons, resize edges, snap) only
    /// comes back when Rune leaves full screen.
    pub fn stop(&mut self, tx: &mut Tx) {
        #[cfg(engine)]
        devices::playback_changed(self);
        self.reset_player_popovers();
        if self.fullscreen { self.fullscreen = false; tx.set_full_screen(false); }
        let position = self.play.take().and_then(|mut p| {
            #[cfg(engine)]
            flush_tap(&mut p);
            let position = position_body(&mut p, true, true);
            if let Some(pl) = p.player { pl.pause(); }
            position
        });
        if let Some(body) = position {
            net::post_then(&self.handle, "/api/position", body, |s, _, _| s.refresh_continuation());
        } else { self.refresh_continuation(); }
        for i in 0..2 { if self.homes[i].is_some() { self.load_home(i); } }
    }

    fn refresh_continuation(&mut self) {
        self.titles.clear();
        if let Some(open) = self.open.last().cloned().filter(|o| o.person.is_none()) {
            let refreshed = self.title(open.card);
            if let Some(current) = self.open.last_mut() { *current = refreshed; }
        }
        self.load_library();
    }

    pub fn finish_credits(&mut self, tx: &mut Tx) {
        if self.play.as_ref().is_some_and(|p| !p.queue.is_empty()) {
            self.next(tx);
            return;
        }
        #[cfg(engine)]
        if let Some(p) = &mut self.play { flush_tap(p); }
        let Some(p) = self.play.as_mut() else { return };
        if p.duration <= 0.0 { return; }
        // Save completion, then stop without a second save at the earlier credits position.
        let duration = (p.duration * 1000.0) as i64;
        let body = serde_json::json!({ "key": p.item.media_key, "p": duration, "d": duration, "final": true }).to_string();
        if let Some(player) = &p.player { player.pause(); }
        self.play = None;
        self.reset_player_popovers();
        if self.fullscreen { self.fullscreen = false; tx.set_full_screen(false); }
        #[cfg(engine)]
        devices::playback_changed(self);
        net::post_then(&self.handle, "/api/position", body, |s, _, _| s.refresh_continuation());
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
/// reading pauses), download as bits per wall second, drops over the last 10 s.
#[cfg(engine)]
fn sample(st: &mut StreamStats, r: backend::Reading, now: f64) {
    st.at = now;
    st.last = r;
    st.wall.push_back((now, r.network_bytes.unwrap_or(r.bytes))); while st.wall.len() > 6 { st.wall.pop_front(); }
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
    if st.bitrate > 0.0 {
        st.history.push_back(st.bitrate); st.down_hist.push_back(st.download);
        while st.history.len() > 60 { st.history.pop_front(); st.down_hist.pop_front(); }
    }
    st.disk_hist.push_back(r.disk_ahead as f32); while st.disk_hist.len() > 60 { st.disk_hist.pop_front(); }
    st.recent_drops = st.drops.back().unwrap_or(&0) - st.drops.front().unwrap_or(&0);
}

fn update_checkpoint(p: &mut Play) {
    if p.is_live() || p.error.is_some() { return; }
    #[cfg(engine)]
    if let Some(v) = &p.video {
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

/// [final_]: playback paused, stopped or moved on. Core sends a final position to the account at once; others it
/// keeps locally and shares nearby at once, and sends to the account at most once a minute (every save here is 5 s
/// apart while playing, and each account write reaches every signed-in device).
fn position_body(p: &mut Play, force: bool, final_: bool) -> Option<String> {
    if p.is_live() || p.item.media_key.is_empty() || (!p.opened && p.last_saved.is_none()) { return None; }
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

/// Fingerprints of tap samples (8 kHz mono s16 from the engine's own decoding), via core's prints.
/// `skips::prints` operates on unnormalized i16-scale floats (`rms > 160.0` silence gate).
#[cfg(engine)]
fn audio_prints_of(buf: &[i16]) -> Vec<u32> {
    let f: Vec<f32> = buf.iter().map(|&x| x as f32).collect();
    jasktv_core::audio_prints(&f)
}

/// Queues one tap segment's 32 kHz PCM for core's embedding classifier. The snapshot is
/// cloned here (the buffer keeps collecting) but the byte conversion and gzip run on net's
/// background tap worker — never on the UI poll. This is audio already decoded for playback:
/// no extra provider stream, and core (wherever it runs) infers. True when queued, or when
/// core already has an equal/longer snapshot of this segment.
#[cfg(engine)]
fn submit_pcm_segment(p: &Play, head: bool, final_: bool) -> bool {
    let buf = if head { &p.head32_buf } else { &p.tail32_buf };
    if buf.len() < 30 * 32000 { return true; }
    let samples = buf.clone();
    let key = p.item.media_key.clone();
    let duration = p.duration;
    let from = if head { p.head32_from } else { p.tail32_from };
    let group = format!("pcm|{}|{}|{from:.6}", key, if head { "head" } else { "tail" });
    let target = net::url(&format!("/api/skips/pcm?k={}&duration={}&kind={}&from={}", enc(&key), duration, if head { "head" } else { "tail" }, from));
    let len = samples.len();
    net::background(group, len, final_, move || {
        let mut raw = Vec::with_capacity(samples.len() * 2);
        for s in &samples { raw.extend_from_slice(&s.to_le_bytes()); }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        {
            use std::io::Write as _;
            if gz.write_all(&raw).is_err() { return; }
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
    let samples = buf.clone();
    let key = p.item.media_key.clone();
    let duration = p.duration;
    let from = if head { p.head_from } else { p.tail_from };
    let group = format!("prints|{}|{}|{from:.6}", key, if head { "head" } else { "tail" });
    let target = net::url("/api/skips/prints");
    let len = samples.len();
    net::background(group, len, final_, move || {
        let prints = audio_prints_of(&samples);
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
    if p.is_live() { return; }
    if !p.head_done && p.head_buf.len() >= 30 * 8000 && p.head_buf.len() > p.head_sent { submit_tap_segment(p, true, final_); }
    if !p.pcm_head_done && p.head32_buf.len() >= 30 * 32000 && p.head32_buf.len() > p.pcm_head_sent { submit_pcm_segment(p, true, final_); }
    if p.tail_active && !p.tail_done && p.tail_buf.len() >= 30 * 8000 && p.tail_buf.len() > p.tail_sent { submit_tap_segment(p, false, final_); }
    if p.tail_active && !p.pcm_tail_done && p.tail32_buf.len() >= 30 * 32000 && p.tail32_buf.len() > p.pcm_tail_sent { submit_pcm_segment(p, false, final_); }
}

/// Uploads whatever tap segments this play collected (called whenever playback of it ends),
/// and marks them sent so the generation branch won't recapture a head core already has.
#[cfg(engine)]
fn flush_tap(p: &mut Play) {
    if p.is_live() { return; }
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
    p.head_prints.clear();
    p.head_carry.clear();
    p.tail_prints.clear();
    p.tail_carry.clear();
    p.match_tried_head = 0;
    p.match_tried_tail = 0;
}

/// Seconds per fingerprint frame (1024 samples at 8 kHz), as core's prints.
const PRINT_STEP: f64 = 1024.0 / 8000.0;

/// Extends running prints from new tap samples. `skips::prints` emits frame 0 as 0 (`prev = None`)
/// and frames 1.. from spectral differences, so we need at least 3072 samples (two overlapping
/// 2048-sample windows) and retain the trailing 2048-sample overlap as the next batch's `prev`.
#[cfg(engine)]
fn feed_prints(carry: &mut Vec<i16>, prints: &mut Vec<u32>, samples: &[i16]) {
    carry.extend_from_slice(samples);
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
    if p.is_live() { return; }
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
        p.head_prints.clear();
        p.head_carry.clear();
        p.tail_prints.clear();
        p.tail_carry.clear();
        p.match_tried_head = 0;
        p.match_tried_tail = 0;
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
        p.tail_prints.clear();
        p.tail_carry.clear();
        p.match_tried_tail = 0;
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
                p.head_buf.clear(); p.head_prints.clear(); p.head_carry.clear();
                p.match_tried_head = 0; p.head_sent = 0; p.head_from = at; p.head_done = at > 30.0;
            }
            if p.tail_active && !p.tail_done {
                p.tail_buf.clear(); p.tail_sent = 0; p.tail_prints.clear(); p.tail_carry.clear();
                p.match_tried_tail = 0; p.tail_from = at;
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
    if total32 > p.tap32_from {
        let new32 = v.tap32_read(p.tap32_from.max(first32), (total32 - p.tap32_from.max(first32)) as usize);
        p.tap32_from = total32;
        if !p.pcm_head_done {
            let want = (600usize * 32000).saturating_sub(p.head32_buf.len());
            p.head32_buf.extend_from_slice(&new32[..want.min(new32.len())]);
            if p.head32_buf.len() >= 600 * 32000 {
                p.pcm_head_done = true;
                p.pcm_head_uploaded = true;
                submit_pcm_segment(p, true, true);
                p.head32_buf.clear();
                p.head32_buf.shrink_to_fit();
                p.pcm_head_sent = 0;
            } else if p.head32_buf.len() >= p.pcm_head_sent + 120 * 32000 {
                // Incremental: core's queue replaces a pending job for this key/head, and its
                // classifier stops once a range exists, so re-sending the growing head is cheap.
                if submit_pcm_segment(p, true, false) { p.pcm_head_sent = p.head32_buf.len(); }
            }
        }
        if p.tail_active && !p.pcm_tail_done {
            let want = (360usize * 32000).saturating_sub(p.tail32_buf.len());
            p.tail32_buf.extend_from_slice(&new32[..want.min(new32.len())]);
            if p.tail32_buf.len() >= 360 * 32000 {
                p.pcm_tail_done = true;
                submit_pcm_segment(p, false, true);
                p.tail32_buf.clear();
                p.tail32_buf.shrink_to_fit();
                p.pcm_tail_sent = 0;
            } else if p.tail32_buf.len() >= p.pcm_tail_sent + 60 * 32000 {
                if submit_pcm_segment(p, false, false) { p.pcm_tail_sent = p.tail32_buf.len(); }
            }
        }
    }
    if total > p.tap_from {
        let new = v.tap_read(p.tap_from.max(first8), (total - p.tap_from.max(first8)) as usize);
        p.tap_from = total;
        if !p.head_done {
            let want = (600usize * 8000).saturating_sub(p.head_buf.len());
            let take = &new[..want.min(new.len())];
            p.head_buf.extend_from_slice(take);
            if p.head_prints.len() < 4800 { feed_prints(&mut p.head_carry, &mut p.head_prints, take); }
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
            if p.tail_prints.len() < 3000 { feed_prints(&mut p.tail_carry, &mut p.tail_prints, take); }
            if p.tail_buf.len() >= 360 * 8000 {
                p.tail_done = true;
                submit_tap_segment(p, false, true);
            } else if p.tail_buf.len() >= p.tail_sent + 60 * 8000 {
                if submit_tap_segment(p, false, false) { p.tail_sent = p.tail_buf.len(); }
            }
        }
    }
    // Live-match known reference stretches against what has been decoded so far.
    if p.item.intro.is_none() && p.head_prints.len() >= 80 && p.head_prints.len() - p.match_tried_head >= 8 {
        p.match_tried_head = p.head_prints.len();
        if let Some(off) = live_match(&p.head_prints, &p.intro_ref) {
            let at = p.head_from + off as f64 * PRINT_STEP;
            eprintln!("jasktv: intro matched live at {at:.0}s for {}", p.item.media_key);
            p.item.intro = Some([at, at + p.intro_ref.len() as f64 * PRINT_STEP]);
        }
    }
    if p.item.credits.is_none() && p.tail_prints.len() >= 80 && p.tail_prints.len() - p.match_tried_tail >= 8 {
        p.match_tried_tail = p.tail_prints.len();
        if let Some(off) = live_match(&p.tail_prints, &p.credits_ref) {
            let at = p.tail_from + off as f64 * PRINT_STEP;
            eprintln!("jasktv: credits matched live at {at:.0}s for {}", p.item.media_key);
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

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    // Publish playback to the Windows media session (no-op elsewhere / with nothing playing).
    smtc::sync(s);
    // Persist volume changes (slider, keys) as they happen.
    if let Some(p) = &s.play {
        if p.volume != s.prefs.volume {
            s.prefs.volume = p.volume;
            s.prefs.save();
        }
    }
    s.clock = now;
    // Returning from a title page: restore the scroll saved for this destination/scope.
    if s.open.len() < s.prev_open_len && s.open.is_empty() && s.results.is_none() && s.searched.is_empty() {
        let y = if s.personal_collection.is_some() { s.personal_scroll } else { s.page_scroll[s.scroll_slot()] };
        if y > 0.0 { tx.scroll_to_y("page", y); }
    }
    s.prev_open_len = s.open.len();
    #[cfg(engine)]
    if net::embedded() { devices::poll(s, tx); }
    let mut changed_stats = false;
    #[cfg(engine)]
    if let Some(p) = &mut s.play {
        if now - p.stream.at >= 1.0 {
            if let Some(r) = p.video.as_ref().and_then(|v| v.reading()) { sample(&mut p.stream, r, now); }
            if p.stats_open { changed_stats = true; }
        }
    }
    if let Some((at, _)) = s.sleep {
        if now >= at {
            s.sleep = None;
            if let Some(p) = &mut s.play { if p.playing() { p.toggle(); } p.shown_until = now + 3.0; }
        } else if s.play.is_some() { tx.wake_after(std::time::Duration::from_secs(30)); }
    }
    if let Some(p) = &mut s.play {
        let shown = p.controls_shown(now, p.playing());
        if shown != p.was_shown { p.was_shown = shown; tx.animated(); }
    }
    if s.play.is_some() {
        s.hover = None;
        s.titles.clear();
    } else if s.hover.as_ref().is_some_and(|(due, _)| now >= *due) {
        if let Some((_, card)) = s.hover.take() { s.title(card); }
    }
    if s.account.is_some() && now >= s.server_due { s.check_servers(); }
    let mut changed = s.dest.is_live_page() && s.play.is_none() && s.poll_live(tx);
    // Sign-in and Home: every 3 s until signed in with a Home that has something (the phone may approve at any
    // moment; core may still be copying lists), else every 30.
    // Signed out with no playlists there is nothing to fill in: stop the 3 s wake (Settings still works).
    let no_playlists_no_account = !s.in_account() && s.playlists.as_ref().is_some_and(|p| p.is_empty());
    let waiting = s.account.is_none() || (s.dest.home().is_some_and(|i| s.scope[i] == 1 && s.server_media_pending(i)))
        || (!no_playlists_no_account && s.homes.iter().any(|h| h.as_ref().is_none_or(|h| h.all.is_empty() && h.shelves.is_empty())));
    // A wake of its own: nothing else may redraw an empty Home.
    if waiting { tx.wake_after(std::time::Duration::from_secs(3)); }
    if now - s.account_at > if waiting { 3.0 } else { 30.0 } {
        s.account_at = now;
        s.check_account();
        // Home again while it isn't there (core may still be fetching the account's playlists).
        if !s.watchlist_pending && !s.removing_watching { s.load_library(); }
        s.load_owned();
        for i in 0..2 { if s.homes[i].as_ref().is_none_or(|h| h.all.is_empty() && h.shelves.is_empty()) { s.load_home(i); } }
    }
    // The waves move on a 30 Hz clock that redraws only the background, not the view, and only for a few seconds
    // after something changes; their own clock stops while they rest, so they pick up where they stopped.
    let moving = s.play.is_none() && s.waves_mode() == "live";
    if moving { s.waves_time.set(s.waves_time.get() + (now - s.waves_last).min(0.1) as f32); }
    s.waves_last = now;
    let art = s.current_art();
    if art != s.art {
        s.art = art.clone();
        if let Some(url) = art { s.tint(url); } else { set_inks(&s.inks, [0.16, 0.17, 0.18]); }
    }
    // The Sources dialog follows what the server is saving, every 2 s.
    if s.open.last().is_some_and(|o| o.sources.is_some()) && now - s.sources_at > 2.0 {
        if let Some((path, l)) = s.sources.clone() {
            if l.saving.iter().any(|x| x.state == "queued" || x.state == "running") { s.fetch_sources(&path, false); }
        }
    }
    // Search as you type, a beat after the last key.
    let q = s.query.text.trim().to_string();
    if q != s.searched {
        s.searched = q.clone();
        if s.dest.is_live_page() {
            s.results = None;
            s.open.clear();
            s.live.set_search(q.clone());
        } else if q.is_empty() { s.results = None; } else {
            s.open.clear();
            s.live.set_search(String::new());
            let asked = q.clone();
            net::get(&s.handle, &format!("/api/search?q={}", enc(&q)), move |s: &mut State, r: Result<Vec<Card>, String>, _| {
                if s.searched == asked { s.results = Some(r.unwrap_or_default()); }
            });
        }
        changed = true;
    }
    // The hero moves on every 14 s.
    if now - s.hero_at > 14.0 && s.play.is_none() && s.open.is_empty() {
        s.hero_at = now;
        if let Some(i) = s.dest.home() {
            let n = s.homes[i].as_ref().map(|h| h.featured.len()).unwrap_or(0);
            // Animated: a change from a timer is applied at once otherwise, and the art would jump, not fade.
            if n > 1 { s.hero[i] = (s.hero[i] + 1) % n; changed = true; tx.animated(); }
        }
    }
    if s.play.as_ref().is_some_and(|p| p.fallback_requested) {
        if let Some(p) = &mut s.play { p.fallback_requested = false; }
        s.start_fallback();
    }
    // Play pressed in the error state, or a busy-provider error whose retry time came: reopen at the checkpoint.
    if s.play.as_ref().is_some_and(|p| p.retry_requested || (p.retry_at > 0.0 && now >= p.retry_at)) {
        if let Some(p) = &mut s.play { p.retry_requested = false; p.retry_at = 0.0; }
        s.retry_playback();
        tx.wake_after(std::time::Duration::from_millis(250));
        return true;
    }
    #[cfg(engine)]
    let (waker, prefs) = (s.waker.clone(), s.prefs.clone());
    if let Some(p) = &mut s.play {
        let previous = p.checkpoint;
        update_checkpoint(p);
        let playing = p.playing();
        let paused = p.was_playing && !playing;
        p.was_playing = playing;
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
        if !p.is_live() && now - p.skips_checked_at >= 30.0 && (p.item.intro.is_none() || p.item.credits.is_none() || p.intro_provisional || p.credits_provisional || p.intro_ref.is_empty() || p.credits_ref.is_empty()) {
            p.skips_checked_at = now;
            let asked = p.item.media_key.clone();
            net::get(&s.handle, &format!("/api/skips?k={}", enc(&asked)), move |s: &mut State, r: Result<serde_json::Value, String>, _| {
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
                        if p.intro_ref.is_empty() { p.intro_ref = u32s(&v["introPrints"]); }
                        if p.credits_ref.is_empty() { p.credits_ref = u32s(&v["creditsPrints"]); }
                    }
                }
            });
        }
        #[cfg(engine)]
        if let Some(v) = &p.video {
            if p.is_live() { p.duration = 0.0; }
            p.opened |= !v.loading();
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
            let why = v.failed().or_else(|| v.open_timed_out().then(|| "5XX: open timed out".to_string()));
            if let Some(why) = why {
                let at = p.checkpoint;
                let was_playing = v.playing();
                let was_opened = p.opened;
                if !p.is_live() && (was_opened || p.recovery_tries > 0) && p.recovery_tries < 2 {
                    p.recovery_tries += 1;
                    save_position(&s.handle, p, false);
                    p.offset = at;
                    p.opened = false;
                    p.pause_after_recovery |= !was_playing;
                    flush_tap(p);
                    reset_tap(p);
                    let url = net::url(&format!("/api/direct?k={}", enc(&p.item.media_key)));
                    p.video = Some(backend::open(url, at, waker.clone(), prefs.clone(), std::time::Duration::from_secs(1)));
                    p.apply_volume();
                    tx.wake_after(std::time::Duration::from_millis(250));
                    return true;
                }
                // The provider busy (5xx: another stream holds its connection, or the last one hasn't closed yet):
                // direct play again shortly, for up to about 20 s, rather than the server's stream.
                // A timed-out open is a stalled provider connection, not a full one: retry it
                // briefly, then let the fallback below switch source instead of spinning for minutes.
                let busy_limit = if why.contains("timed out") { 5 } else { 10 };
                if why.contains("5XX") && p.busy_tries < busy_limit {
                    p.busy_tries += 1;
                    eprintln!("jasktv: the provider is busy ({why}); trying again ({})", p.busy_tries);
                    let at = if p.is_live() { 0.0 } else { p.checkpoint };
                    let url = net::url(&format!("/api/direct?k={}", enc(&p.item.media_key)));
                    flush_tap(p);
                    reset_tap(p);
                    // 2 s apart, about 20 s in all: providers can take that long to let go of a closed stream.
                    p.video = Some(backend::open(url, at, waker.clone(), prefs.clone(), std::time::Duration::from_secs(2)));
                    p.apply_volume();
                    tx.wake_after(std::time::Duration::from_millis(250));
                    return true;
                }
                // FFmpeg plays anything a converted stream could, and the provider's limits are the same either
                // way: say what went wrong instead of switching paths.
                eprintln!("jasktv: FFmpeg couldn't play this ({why})");
                let busy = why.contains("5XX");
                p.error = Some(if busy { "The provider is busy: another stream is using your connection. Retrying automatically…".into() }
                    else { format!("Couldn't play this ({why})") });
                // Busy is transient (the other stream ends, or core's idle work aborts): keep trying
                // every 10 s after the fast retries above, for as long as the player stays open.
                if busy { p.retry_at = now + 10.0; if p.item.tmdb.is_some() { p.fallback_requested = true; } }
                p.offset = p.checkpoint;
                flush_tap(p);
                reset_tap(p);
                p.video = None;
                save_position(&s.handle, p, true);
                tx.wake_after(std::time::Duration::from_millis(250));
                return true;
            }
            if v.ended() {
                if p.is_live() {
                    p.error = Some("The live broadcast ended.".into());
                    p.video = None;
                } else if s.prefs.autoplay { s.next(tx); } else { v.set_playing(false); }
                tx.wake_after(std::time::Duration::from_millis(250));
                return true;
            }
        }
        if matches!(state, Some(rune::PlayerState::Playing | rune::PlayerState::Ready)) {
            p.opened = true;
            p.previous = None;
            if matches!(state, Some(rune::PlayerState::Playing)) { p.tried_sources.clear(); }
        }
        if matches!(state, Some(rune::PlayerState::Failed(_))) && p.error.is_none() {
            p.previous = None;
            p.error = Some("This didn't play.".into());
        }
        let ended = matches!(state, Some(rune::PlayerState::Ended)) || (p.duration > 0.0 && p.time() >= p.duration - 0.5 && !p.playing() && p.player.is_some());
        if ended {
            if !cfg!(engine) || s.prefs.autoplay { s.next(tx); }
            else if let Some(pl) = &p.player { pl.pause(); }
        }
        // While it opens, the spinner turns smoothly; otherwise four checks a second are enough.
        let opening = s.play.as_ref().is_some_and(|p| p.loading());
        tx.wake_after(std::time::Duration::from_millis(if opening { 16 } else { 250 }));
        // Paused, nothing moves: redraw only when the time (after a seek) or the read-ahead changed, so a paused 4K
        // window isn't composed and tone-mapped again four times a second.
        if let Some(p) = &mut s.play {
            #[cfg(engine)]
            let read_to = p.video.as_ref().and_then(|v| v.reading()).map_or(0, |r| r.read_to as i64);
            #[cfg(not(engine))]
            let read_to = 0;
            let now_drawn = (!p.playing() && !opening && p.error.is_none()).then(|| ((p.time() * 4.0) as i64, read_to));
            if now_drawn.is_none() || now_drawn != p.drawn { changed = true; }
            p.drawn = now_drawn;
        } else { changed = true; }
    } else if s.waves_mode() == "live" {
        tx.wake_after(std::time::Duration::from_millis(33));
    } else if s.open.is_empty() && s.dest.home().is_some() {
        // Asleep until the hero's next turn.
        tx.wake_after(std::time::Duration::from_secs_f64((s.hero_at + 14.05 - now).max(0.05)));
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

pub fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    use rune::Key;
    #[cfg(engine)]
    if s.devices.open { return false; }
    if s.play.is_none() { s.stir(tx); }
    if s.play.is_some() {
        // A player popover is modal: arrows/OK/space belong to its focus list, not to seek
        // and play/pause behind it. Only transport media keys (and Escape) act here.
        if s.player_sources || s.player_episodes {
            match &ev.key {
                Key::Escape => { s.dismiss_sources(); return true; }
                Key::Media(m) => {
                    use rune::MediaKey;
                    let (playing, live, queued, t) = {
                        let p = s.play.as_ref().unwrap();
                        (p.playing(), p.is_live(), !p.queue.is_empty(), p.time())
                    };
                    match m {
                        MediaKey::PlayPause => { if let Some(p) = &mut s.play { p.toggle(); } }
                        MediaKey::Play => { if !playing { if let Some(p) = &mut s.play { p.toggle(); } } }
                        MediaKey::Pause => { if playing { if let Some(p) = &mut s.play { p.toggle(); } } }
                        MediaKey::Next => { if live { s.channel(1); } else if queued { s.next(tx); } else { return false; } }
                        MediaKey::Previous => { if live { s.channel(-1); } else if t > 15.0 { s.seek_to(0.0); } else { return false; } }
                        MediaKey::Stop => s.stop(tx),
                        _ => return false,
                    }
                    return true;
                }
                _ => return false,
            }
        }
        let p = s.play.as_mut().unwrap();
        // On a TV remote, arrows and OK seek and pause while the controls are hidden, then move between and press them.
        #[cfg(target_os = "android")]
        let hidden = !p.controls_shown(s.clock, p.playing());
        p.shown_until = s.clock + 3.0;
        let t = p.time();
        #[cfg(target_os = "android")]
        if !hidden && matches!(&ev.key, Key::Left | Key::Right | Key::Enter) { return false; }
        // The Tracks/Speed menu rows take arrow focus; don't let arrows seek/volume over it.
        if p.player_menu.is_some() && matches!(&ev.key, Key::Left | Key::Right | Key::Up | Key::Down) { return false; }
        let ctrl = ev.mods.ctrl || ev.mods.cmd;
        match &ev.key {
            #[cfg(target_os = "android")]
            Key::Enter => { p.toggle(); tx.focus("pause", true); return true; }
            // A TV remote has its own volume keys: there Up and Down move between the player's buttons.
            #[cfg(not(target_os = "android"))]
            Key::Up => { p.adjust_volume(Some(0.05)); return true; }
            #[cfg(not(target_os = "android"))]
            Key::Down => { p.adjust_volume(Some(-0.05)); return true; }
            Key::Media(m) => {
                use rune::MediaKey;
                let live = p.is_live();
                match m {
                    MediaKey::PlayPause => p.toggle(),
                    MediaKey::Play => { if !p.playing() { p.toggle(); } }
                    MediaKey::Pause => { if p.playing() { p.toggle(); } }
                    MediaKey::FastForward => s.seek_to(t + 10.0),
                    MediaKey::Rewind => s.seek_to(t - 10.0),
                    MediaKey::Next => { if live { s.channel(1); } else if !p.queue.is_empty() { s.next(tx); } else { return false; } }
                    MediaKey::Previous => { if live { s.channel(-1); } else if t > 15.0 { s.seek_to(0.0); } else { return false; } }
                    MediaKey::Stop => s.stop(tx),
                    _ => return false,
                }
                return true;
            }
            Key::Text(k) if !ctrl && k.eq_ignore_ascii_case("m") => { p.adjust_volume(None); return true; }
            Key::Escape if s.player_sources || s.player_episodes => { s.dismiss_sources(); return true; }
            Key::Escape if p.panels_open() => { p.close_panels(); return true; }
            Key::Escape => { if s.fullscreen { tx.instant(); s.fullscreen = false; tx.set_full_screen(false); } else { s.stop(tx); } return true; }
            Key::Text(k) if !ctrl && (k == " " || k.eq_ignore_ascii_case("k")) => { p.toggle(); return true; }
            Key::Text(k) if !ctrl && k.eq_ignore_ascii_case("f") => { tx.instant(); s.fullscreen = !s.fullscreen; tx.set_full_screen(s.fullscreen); return true; }
            Key::Left if p.is_live() => { s.channel(-1); return true; }
            Key::Right if p.is_live() => { s.channel(1); return true; }
            Key::Left => { s.seek_to(t - 10.0); return true; }
            Key::Right => { s.seek_to(t + 10.0); return true; }
            _ => return false,
        }
    }
    if matches!(&ev.key, Key::Escape) && s.pin_entry.take().is_some() { return true; }
    if matches!(&ev.key, Key::Escape) && std::mem::take(&mut s.tv_keys) { return true; }
    if s.dest.is_live_page() && matches!(&ev.key, Key::Escape) && (s.live.close_picker() || (s.open.is_empty() && s.live.leave_guide())) { tx.instant(); return true; }
    // Leave Escape, focus and activation to Rune's modal before the page shortcuts see them.
    if s.open.last().is_some_and(|o| o.sources.is_some()) { return false; }
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    match &ev.key {
        Key::Text(t) if ctrl && t.eq_ignore_ascii_case("f") => { tx.focus("search", true); true }
        Key::Text(t) if ctrl && t == "," => { s.select(Dest::Settings, tx); true }
        Key::Text(t) if ctrl && ["1", "2", "3", "4", "5", "6"].contains(&t.as_str()) => {
            let i: usize = t.parse().unwrap_or(1);
            s.select(Dest::ALL[i - 1], tx);
            true
        }
        Key::Escape if !s.open.is_empty() => { s.back(tx); true }
        Key::Escape if !s.query.text.is_empty() => { s.query = TextEdit::new(""); true }
        _ => { tx.wake_after(std::time::Duration::from_millis(150)); false }
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    let mut spec = AppSpec::without_init("jaskTV", (1440.0, 900.0), ui::view);
    spec.min_size = Some((960.0, 600.0));
    spec.setup = Some(|s: &mut State, waker: Waker| {
        // Posters keep only their small encoded bytes once they're on the GPU (decoded again if a texture is lost),
        // so hundreds of them don't hold hundreds of MB of pixels in system memory.
        let limits = rune::ImageLimits::new().with_gpu_only(true).with_first_frame_only(true);
        s.images.cache = Some(ImageCache::new(waker.clone()).with_default_limits(limits));
        #[cfg(not(target_arch = "wasm32"))]
        net::start();
        #[cfg(engine)]
        if net::embedded() { devices::start(s); }
        s.waker = Some(waker);
        if !s.prefs.server_base.is_empty() {
            net::set_manual(s.prefs.server_base.clone(), s.prefs.server_secret.clone());
            s.server_addr_edit = TextEdit::new(s.prefs.server_base.clone());
            s.server_secret_edit = TextEdit::new(s.prefs.server_secret.clone()).secure();
        }
        s.load_playlists();
        s.load_settings_keys();
        s.load_home(0);
        s.load_home(1);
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
        if let Ok(start) = std::env::var("JASKTV_START") {
            // play:<seconds>:<media key> opens the player straight on that file.
            if let Some(rest) = start.strip_prefix("play:") {
                if let Some((at, key)) = rest.split_once(':') {
                    let ms = at.parse::<f64>().map(|a| (a * 1000.0) as i64).ok();
                    s.play(Playing { media_key: key.to_string(), title: "Test".into(), start: ms, ..Default::default() }, vec![]);
                }
            }
            let p: Vec<&str> = start.split(':').collect();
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
        s.load_library();
        s.load_owned();
        net::get(&s.handle, "/api/watching", |s, r: Result<Vec<Watching>, String>, _| {
            if s.library.is_none() {
                if let Ok(rows) = r { s.watching = rows; }
            }
        });
    });
    spec.poll = Some(poll);
    let app = App::new(spec).titlebar(Titlebar::new(40.0)).on_key_capture(on_key);
    // Hardware mediatransport keys (keyboard ⏯/⏭/⏮ and TV remotes) arrive as Key::Media in on_key.
    let app = app.media_keys();
    let app = app
        .on_focus(|s: &mut State, focused: bool, tx: &mut Tx| {
            #[cfg(engine)]
            { s.devices.focused = focused; }
            if focused && s.play.is_none() { s.stir(tx); }
        });
    // The exe's own icon (build.rs embeds assets/jasktv.ico as resource 1) on the window and the taskbar.
    #[cfg(windows)]
    rune::set_app_icon_resource(1);
    let handle = app.handle();
    let ready = handle.clone();
    app.init(move || State {
        #[cfg(engine)]
        devices: Default::default(),
        handle,
        live: Default::default(),
        dest: Dest::Home,
        query: TextEdit::new(""),
        account: None, account_at: -10.0, email: TextEdit::new(""), password: TextEdit::new("").secure(),
        sign_in_note: None, signing_in: false, show_sign_in: false,
        playlists: None, playlist_note: None, adding_playlist: false, pl_kind: 0,
        pl_name: TextEdit::new(""), pl_url: TextEdit::new(""), pl_user: TextEdit::new(""),
        pl_pass: TextEdit::new("").secure(), pl_mac: TextEdit::new(""),
        tmdb_key_edit: TextEdit::new("").secure(), tmdb_hint: None, pair_code_edit: TextEdit::new(""),
        omdb_key_edit: TextEdit::new("").secure(), omdb_hint: None, server_health: None,
        server_addr_edit: TextEdit::new(""), server_secret_edit: TextEdit::new("").secure(),
        account_note: None, enrolled_cache: None,
        searched: String::new(),
        results: None, search_scope: 0, search_type: 0,
        homes: [None, None],
        library: None,
        server_owned: None, owned_request: 0,
        watchlist_pending: false,
        resume_on_start: None,
        library_request: 0,
        watchlist_note: None,
        watching_note: None,
        imdb_scores: HashMap::new(),
        removing_watching: false,
        watching: vec![],
        server: ServerState::Checking, server_due: 0.0, server_request: 0, server_hover: false,
        matching: None,
        open: vec![],
        hover: None,
        titles: Default::default(),
        hero: [0, 0],
        hero_at: 0.0,
        hover_row: None,
        probes: HashMap::new(),
        sources: None, sources_at: 0.0, sources_gen: 0, sources_target: None, episodes_gen: 0, source_filter: 0, source_note: None, player_sources: false, fallback_pending: false, fallback_for: None,
        player_episodes: false, player_title: None, player_episode_season: None,
        play: None,
        images: Images { cache: None, slots: RefCell::new(HashMap::new()) },
        clock: 0.0,
        waker: None,
        fullscreen: false,
        sleep: None,
        lib_type: 0,
        sorts: [0; 7], genres: [None, None, None, None, None, None, None], page_scroll: [0.0; 7], prev_open_len: 0,
        scope: [0, 0],
        menu: None,
        art: None,
        accents: HashMap::new(),
        row_focus: HashMap::new(),
        row_left: None,
        pin_entry: None,
        parental_ok: false,
        tv_keys: false,
        waves_time: rune::Live::new(0.0),
        waves_until: 8.0,
        waves_last: 0.0,
        inks: std::array::from_fn(|_| rune::Live::new([0.0, 0.0, 0.0, 1.0])),
        zoom: 1.0,
        fit_zoom: 1.0,
        prefs: prefs::Prefs::load(),
    })
    .on_ready(move |_| {
        // The desktop app's scale: the screen's width over 1500 points, between 1 and 1.4.
        #[cfg(not(target_arch = "wasm32"))]
        let width = rune::displays().into_iter().find(|d| d.primary).map(|d| d.size.0 as f64 / d.scale.max(1.0));
        // In a browser: the screen's width in CSS pixels.
        #[cfg(target_arch = "wasm32")]
        let width = web_sys::window().and_then(|w| w.screen().ok()).and_then(|s| s.width().ok()).map(f64::from);
        let zoom = width.map(|w| (w / 1500.0).clamp(1.0, 1.4) as f32).unwrap_or(1.0);
        ready.update(move |s, tx| { tx.instant(); s.fit_zoom = zoom; s.apply_size(); })
    })
    .run();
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

/// The waves' four tones from the accent: near black up to a bright, slightly shifted version of it.
fn set_inks(inks: &[rune::Live<[f32; 4]>; 4], accent: [f32; 3]) {
    let (h, s, _) = hsv(accent[0], accent[1], accent[2]);
    let tone = |dh: f32, s: f32, v: f32| { let c = rgb((h * 360.0 + dh + 360.0) % 360.0 / 360.0, s.clamp(0.0, 1.0), v); [c[0], c[1], c[2], 1.0] };
    let tones = [tone(0.0, s, 0.03), tone(-6.0, s, 0.17), tone(4.0, s * 0.95, 0.36), tone(14.0, s * 0.7, 0.62)];
    for (live, t) in inks.iter().zip(tones) { live.set(t); }
}

