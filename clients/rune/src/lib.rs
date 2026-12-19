//! jaskTV in Rune: the desktop app's screens (glass sidebar with Keep watching, Movies and Shows homes, Library,
//! search, title pages, the player) drawn by Rune's GPU renderer, from the jaskTV server's /api. The same code runs
//! natively on Windows and in the browser.

mod icons;
mod model;
mod net;
pub mod prefs;
#[cfg(windows)]
mod video;
#[cfg(engine)]
mod backend;
#[cfg(target_os = "android")]
mod mpv;
#[cfg(target_os = "android")]
pub mod android;
mod ui;
mod components;
#[cfg(engine)]
mod devices;

use std::cell::RefCell;
use std::collections::HashMap;

use rune::{App, AppHandle, AppSpec, Image, ImageCache, KeyEvent, Player, TextEdit, Titlebar, Tx, Waker};

pub use model::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dest { Movies, Shows, Live, Library, Settings }

impl Dest {
    pub const ALL: [Dest; 4] = [Dest::Movies, Dest::Shows, Dest::Live, Dest::Library];
    pub fn label(self) -> &'static str { match self { Dest::Movies => "Movies", Dest::Shows => "Shows", Dest::Live => "Live TV", Dest::Library => "Library", Dest::Settings => "Settings" } }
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
    /// Controls show until this time (on the poll clock); moving the pointer brings them back.
    pub shown_until: f64,
    /// Where the seek bar is being dragged to.
    pub scrub: Option<f64>,
    /// The fraction of the seek bar under the pointer, for its time tooltip.
    pub hover_at: Option<f32>,
    pub error: Option<String>,
    /// On Windows, the platform's engine plays the file itself (backend.rs; FFmpeg there); None once it fell back to
    /// the server's remuxed stream (`player`), which restarts at every seek. The browser always uses that stream.
    #[cfg(engine)]
    pub video: Option<Box<dyn backend::Backend>>,
    /// Times direct play was tried again after the provider said it was busy (a 5xx: its connection limit).
    #[cfg(engine)]
    pub busy_tries: u32,
}

impl Play {
    fn is_live(&self) -> bool { self.item.media_key.starts_with("live|") }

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
        #[cfg(engine)]
        if let Some(v) = &self.video {
            if v.ended() && !self.is_live() { v.seek(0.0); v.set_playing(true); } else { v.set_playing(!v.playing()); }
            return;
        }
        if let Some(p) = &self.player { if p.is_playing() { p.pause(); } else { p.play(); } }
    }
    pub fn adjust_volume(&mut self, delta: Option<f32>) {
        if let Some(by) = delta {
            self.volume = (self.volume + by).clamp(0.0, 1.0);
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
    pub dest: Dest,
    pub query: TextEdit,
    pub searched: String,
    pub results: Option<Vec<Card>>,
    pub homes: [Option<Home>; 2],
    pub library: Option<Library>,
    pub watching: Vec<Watching>,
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
    /// Which sources the dialog shows: 0 all, 1 your server, 2 playlists, 3 torrents.
    pub source_filter: u8,
    /// What the last Save said, for a moment.
    pub source_note: Option<String>,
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
    pub lib_genre: Option<String>,
    pub lib_sort: u8,
    /// Movies and Shows: showing only what's on your server instead of the home.
    pub server_view: [bool; 2],
    /// The open dropdown ("sort", "genre").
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
            if joined { s.sign_in_note = None; s.load_home(0); s.load_home(1); s.load_library(); }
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
                Ok(v) if v["ok"] == true => { s.password = TextEdit::new("").secure(); s.check_account(); }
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
            if s.dest == Dest::Library && matches!(&s.server, ServerState::Connected(_)) {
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

    pub fn load_matching(&mut self) {
        net::get(&self.handle, "/api/matching", |s: &mut State, r: Result<model::MatchingSummary, String>, _| {
            s.matching = r.ok();
        });
    }

    pub fn load_library(&mut self) {
        net::get(&self.handle, "/api/library", |s: &mut State, r: Result<Library, String>, _| if let Ok(l) = r {
            s.watching = l.watching.clone();
            s.library = Some(l);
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
        self.dest = d;
        self.live.close_picker();
        if d == Dest::Live { self.poll_live(tx); }
        self.open.clear();
        self.query = TextEdit::new("");
        self.live.set_search(String::new());
        self.searched.clear();
        self.results = None;
        if let Some(i) = d.home() { self.load_home(i); }
        if d == Dest::Library { self.load_library(); }
        if d == Dest::Settings { self.load_matching(); }
        tx.scroll_to_y("page", 0.0);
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
        net::get(&self.handle, &format!("/api/title/{kind}/{id}"), move |s, r: Result<TitlePage, String>, _| {
            let current = |(at, o): &(f64, Open)| *at == stamp && matches(o);
            let Ok(page) = r else { s.titles.retain(|item| !current(item)); return };
            let eps = page.merged();
            let season = eps.iter().rev().find(|(e, _)| e.position.as_ref().is_some_and(|x| x.p > 0)).or(eps.first()).map_or(1, |(e, _)| e.season);
            if let Some((_, cached)) = s.titles.iter_mut().find(|item| current(item)) {
                cached.season = season;
                cached.page = Some(page.clone());
            }
            for o in s.open.iter_mut().filter(|o| matches(o) && o.page.is_none()) {
                o.season = season;
                o.page = Some(page.clone());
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
                let h = self.homes[i].as_ref()?;
                if self.server_view[i] { return h.owned.iter().filter(|c| (i == 1) == c.show).find_map(pick); }
                h.featured.get(self.hero[i] % h.featured.len().max(1)).and_then(pick)
            }
            Dest::Library => self.watching.first().and_then(|w| pick(&w.card)),
            Dest::Live | Dest::Settings => None,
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
        self.open.pop();
        tx.scroll_to_y("page", 0.0);
    }

    fn show_sources(&mut self, episode: Option<(i64, i64)>) {
        if let Some(o) = self.open.last_mut() {
            o.sources = Some(SourcesSheet { episode, expanded: false });
            let card = o.card.clone();
            let Some(tmdb) = card.tmdb else { return };
            let mut path = format!("/api/sources/{}/{tmdb}", if card.show { "show" } else { "movie" });
            if let Some((se, ep)) = episode { path.push_str(&format!("?s={se}&e={ep}")); }
            self.sources = None;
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
        let target = if full { format!("{path}{}torrents=1", if path.contains('?') { "&" } else { "?" }) } else { path.to_string() };
        net::get(&self.handle, &target, move |s: &mut State, r: Result<model::Sources, String>, _| {
            let Ok(list) = r else { return };
            let open = s.open.last().is_some_and(|o| o.sources.is_some());
            if !open || s.sources.as_ref().is_some_and(|(p, _)| *p != asked) { return; }
            // A quick answer never replaces a full one (it has no torrents).
            if !full && s.sources.as_ref().is_some_and(|(_, l)| l.torrents == "done") {
                if let Some((_, l)) = &mut s.sources { l.saving = list.saving; }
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
        });
    }

    /// Has the server save a source into its library; the dialog shows its progress.
    pub fn save_source(&mut self, src: &model::Source, episode: Option<(i64, i64)>) {
        let Some(o) = self.open.last() else { return };
        let body = serde_json::json!({ "key": src.key, "tmdb": o.card.tmdb, "show": o.card.show,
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
    }

    pub fn play(&mut self, item: Playing, queue: Vec<Playing>) {
        #[cfg(engine)]
        devices::playback_changed(self);
        if let Some(old) = self.play.take().and_then(|p| p.player) { old.pause(); }
        let start = item.start.filter(|ms| *ms > 5_000).map(|ms| ms as f64 / 1000.0).unwrap_or(0.0);
        #[cfg(engine)]
        let video = backend::open(net::url(&format!("/api/direct?k={}", enc(&item.media_key))), start, self.waker.clone(), self.prefs.clone(), std::time::Duration::ZERO);
        self.play = Some(Play {
            player: None, previous: None, opened: false, item, queue, offset: start, duration: 0.0,
            saved_at: self.clock, shown_until: self.clock + 3.0, scrub: None, hover_at: None, error: None,
            volume: 1.0, muted: false, fill: false, player_menu: None, stats_open: false, stream: StreamStats::default(), was_shown: true, drawn: None,
            #[cfg(engine)]
            video: Some(video),
            #[cfg(engine)]
            busy_tries: 0,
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

    fn fall_back(&mut self, at: f64) {
        let Some(p) = &mut self.play else { return };
        #[cfg(engine)]
        { p.video = None; }
        p.close_panels();
        let key = p.item.media_key.clone();
        net::get(&self.handle, &format!("/api/probe?k={}", enc(&key)), move |s: &mut State, r: Result<Probe, String>, _| {
            let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key) else { return };
            match r {
                Ok(probe) => {
                    p.duration = probe.duration;
                    let restart = !cfg!(engine) && at >= probe.duration - 30.0;
                    s.seek_to(if restart { 0.0 } else { at });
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
        if self.fullscreen { self.fullscreen = false; tx.set_full_screen(false); }
        if let Some(p) = self.play.take() { save_position(&p); if let Some(pl) = p.player { pl.pause(); } }
        self.load_library();
        for i in 0..2 { if self.homes[i].is_some() { self.load_home(i); } }
    }

    pub fn next(&mut self, tx: &mut Tx) {
        if self.play.as_ref().is_some_and(|p| p.queue.is_empty()) { self.stop(tx); return; }
        let Some(p) = self.play.take() else { return };
        save_position(&p);
        if let Some(pl) = &p.player { pl.pause(); }
        let mut queue = p.queue;
        let item = queue.remove(0);
        self.play(item, queue);
    }
}

/// One stream sample: bitrate as bits read per second of video read (right even while the read-ahead is full and
/// reading pauses), download as bits per wall second, drops over the last 10 s.
#[cfg(engine)]
fn sample(st: &mut StreamStats, r: backend::Reading, now: f64) {
    st.at = now;
    st.last = r;
    st.wall.push_back((now, r.bytes)); while st.wall.len() > 6 { st.wall.pop_front(); }
    st.drops.push_back(r.dropped); while st.drops.len() > 11 { st.drops.pop_front(); }
    if let Some(&(b, t)) = st.media.back() { if r.read_to < t || r.read_to - t > 120.0 || r.bytes < b { st.media.clear(); } }
    if st.media.back().is_none_or(|&(_, t)| r.read_to > t) { st.media.push_back((r.bytes, r.read_to)); }
    while st.media.len() > 12 { st.media.pop_front(); }
    if let (Some(&(b0, t0)), Some(&(b1, t1))) = (st.media.front(), st.media.back()) {
        if t1 - t0 >= 1.0 { st.bitrate = ((b1 - b0).max(0) as f64 * 8.0 / (t1 - t0)) as f32; }
    }
    if st.bitrate > 0.0 { st.history.push_back(st.bitrate); while st.history.len() > 60 { st.history.pop_front(); } }
    if let (Some(&(w0, b0)), Some(&(w1, b1))) = (st.wall.front(), st.wall.back()) {
        st.download = if w1 > w0 { ((b1 - b0).max(0) as f64 * 8.0 / (w1 - w0)) as f32 } else { 0.0 };
    }
    st.recent_drops = st.drops.back().unwrap_or(&0) - st.drops.front().unwrap_or(&0);
}

fn save_position(p: &Play) {
    if p.is_live() { return; }
    let (t, d) = (p.time(), p.duration);
    if t < 5.0 || p.item.media_key.is_empty() { return; }
    net::post("/api/position", serde_json::json!({ "key": p.item.media_key, "p": (t * 1000.0) as i64, "d": (d * 1000.0) as i64 }).to_string());
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.clock = now;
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
    if s.account.is_some() && s.signed_in() && now >= s.server_due { s.check_servers(); }
    let mut changed = s.dest == Dest::Live && s.play.is_none() && s.signed_in() && s.poll_live(tx);
    // Sign-in and Home: every 3 s until signed in with a Home that has something (the phone may approve at any
    // moment; core may still be copying lists), else every 30.
    let waiting = !s.signed_in() || s.account.is_none() || s.homes.iter().any(|h| h.as_ref().is_none_or(|h| h.all.is_empty() && h.shelves.is_empty()));
    // A wake of its own: nothing else may redraw an empty Home.
    if waiting { tx.wake_after(std::time::Duration::from_secs(3)); }
    if now - s.account_at > if waiting { 3.0 } else { 30.0 } {
        s.account_at = now;
        s.check_account();
        // Home again while it isn't there (core may still be fetching the account's playlists).
        if s.signed_in() && s.library.is_none() {
            net::get(&s.handle, "/api/watching", |s, r: Result<Vec<Watching>, String>, _| {
                if let (true, Ok(rows)) = (s.library.is_none(), r) { if s.watching != rows { s.watching = rows; } }
            });
        }
        if s.signed_in() { for i in 0..2 { if s.homes[i].as_ref().is_none_or(|h| h.all.is_empty() && h.shelves.is_empty()) { s.load_home(i); } } }
    }
    // The waves move on a 30 Hz clock that redraws only the background, not the view, and only for a few seconds
    // after something changes; their own clock stops while they rest, so they pick up where they stopped.
    let moving = s.play.is_none() && s.waves_mode() == "live";
    if moving { s.waves_time.set(s.waves_time.get() + (now - s.waves_last).min(0.1) as f32); }
    s.waves_last = now;
    let art = s.current_art();
    if art != s.art {
        s.art = art.clone();
        if let Some(url) = art { s.tint(url); }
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
        if s.dest == Dest::Live {
            s.results = None;
            s.open.clear();
            s.live.set_search(q.clone());
        } else if q.is_empty() { s.results = None; } else {
            s.open.clear();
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
    #[cfg(engine)]
    let (waker, prefs) = (s.waker.clone(), s.prefs.clone());
    if let Some(p) = &mut s.play {
        if now - p.saved_at > 10.0 { p.saved_at = now; save_position(p); }
        let state = p.player.as_ref().map(|pl| pl.state());
        #[cfg(engine)]
        if let Some(v) = &p.video {
            p.duration = if p.is_live() { 0.0 } else { v.duration() };
            p.opened |= !v.loading();
            if let Some(why) = v.failed() {
                // The provider busy (5xx: another stream holds its connection, or the last one hasn't closed yet):
                // direct play again shortly, for up to about 20 s, rather than the server's stream.
                if why.contains("5XX") && p.busy_tries < 10 {
                    p.busy_tries += 1;
                    eprintln!("jasktv: the provider is busy ({why}); trying again ({})", p.busy_tries);
                    let at = if p.is_live() { 0.0 } else { p.time() };
                    let url = net::url(&format!("/api/direct?k={}", enc(&p.item.media_key)));
                    // 2 s apart, about 20 s in all: providers can take that long to let go of a closed stream.
                    p.video = Some(backend::open(url, at, waker.clone(), prefs.clone(), std::time::Duration::from_secs(2)));
                    p.apply_volume();
                    tx.wake_after(std::time::Duration::from_millis(250));
                    return true;
                }
                // FFmpeg plays anything a converted stream could, and the provider's limits are the same either
                // way: say what went wrong instead of switching paths.
                eprintln!("jasktv: FFmpeg couldn't play this ({why})");
                p.error = Some(if why.contains("5XX") { "The provider is busy: another stream is using your connection. Try again in a moment.".into() }
                    else { format!("Couldn't play this ({why})") });
                p.video = None;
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

pub fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    use rune::Key;
    #[cfg(engine)]
    if s.devices.open { return false; }
    if s.play.is_none() { s.stir(tx); }
    if s.play.is_some() {
        let p = s.play.as_mut().unwrap();
        // On a TV remote, arrows and OK seek and pause while the controls are hidden, then move between and press them.
        #[cfg(target_os = "android")]
        let hidden = !p.controls_shown(s.clock, p.playing());
        p.shown_until = s.clock + 3.0;
        let t = p.time();
        #[cfg(target_os = "android")]
        if !hidden && matches!(&ev.key, Key::Left | Key::Right | Key::Enter) { return false; }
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
                    MediaKey::Next if live => s.channel(1),
                    MediaKey::Previous if live => s.channel(-1),
                    MediaKey::Stop => s.stop(tx),
                    _ => return false,
                }
                return true;
            }
            Key::Text(k) if k.eq_ignore_ascii_case("m") => { p.adjust_volume(None); return true; }
            Key::Escape if p.panels_open() => { p.close_panels(); return true; }
            Key::Escape => { if s.fullscreen { tx.instant(); s.fullscreen = false; tx.set_full_screen(false); } else { s.stop(tx); } return true; }
            Key::Text(k) if k == " " || k.eq_ignore_ascii_case("k") => { p.toggle(); return true; }
            Key::Text(k) if k.eq_ignore_ascii_case("f") => { tx.instant(); s.fullscreen = !s.fullscreen; tx.set_full_screen(s.fullscreen); return true; }
            Key::Left if p.is_live() => { s.channel(-1); return true; }
            Key::Right if p.is_live() => { s.channel(1); return true; }
            Key::Left => { s.seek_to(t - 10.0); return true; }
            Key::Right => { s.seek_to(t + 10.0); return true; }
            _ => return false,
        }
    }
    if matches!(&ev.key, Key::Escape) && s.pin_entry.take().is_some() { return true; }
    if matches!(&ev.key, Key::Escape) && std::mem::take(&mut s.tv_keys) { return true; }
    if s.dest == Dest::Live && matches!(&ev.key, Key::Escape) && (s.live.close_picker() || (s.open.is_empty() && s.live.leave_guide())) { return true; }
    // Leave Escape, focus and activation to Rune's modal before the page shortcuts see them.
    if s.open.last().is_some_and(|o| o.sources.is_some()) { return false; }
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    match &ev.key {
        Key::Text(t) if ctrl && t.eq_ignore_ascii_case("f") => { tx.focus("search", true); true }
        Key::Text(t) if ctrl && t == "," => { s.select(Dest::Settings, tx); true }
        Key::Text(t) if ctrl && ["1", "2", "3", "4"].contains(&t.as_str()) => {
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
        s.load_home(0);
        s.load_home(1);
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
        net::get(&s.handle, "/api/watching", |s, r: Result<Vec<Watching>, String>, _| {
            if s.library.is_none() {
                if let Ok(rows) = r { s.watching = rows; }
            }
        });
    });
    spec.poll = Some(poll);
    let app = App::new(spec).titlebar(Titlebar::new(40.0)).on_key_capture(on_key);
    // The TV remote's play, pause, rewind and fast-forward keys.
    #[cfg(target_os = "android")]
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
        dest: Dest::Movies,
        query: TextEdit::new(""),
        account: None, account_at: -10.0, email: TextEdit::new(""), password: TextEdit::new("").secure(),
        sign_in_note: None, signing_in: false,
        searched: String::new(),
        results: None,
        homes: [None, None],
        library: None,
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
        sources: None, sources_at: 0.0, source_filter: 0, source_note: None,
        play: None,
        images: Images { cache: None, slots: RefCell::new(HashMap::new()) },
        clock: 0.0,
        waker: None,
        fullscreen: false,
        sleep: None,
        lib_type: 0,
        lib_genre: None,
        lib_sort: 0,
        server_view: [false, false],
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

