//! jaskTV in Rune: the desktop app's screens (glass sidebar with Keep watching, Movies and Shows homes, Library,
//! search, title pages, the player) drawn by Rune's GPU renderer, from the jaskTV server's /api. The same code runs
//! natively on Windows and in the browser.

mod icons;
mod model;
mod net;
mod ui;

use std::cell::RefCell;
use std::collections::HashMap;

use rune::{App, AppHandle, AppSpec, Image, ImageCache, KeyEvent, Player, TextEdit, Titlebar, Tx, Waker};

pub use model::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dest { Movies, Shows, Live, Library }

impl Dest {
    pub const ALL: [Dest; 4] = [Dest::Movies, Dest::Shows, Dest::Live, Dest::Library];
    pub fn label(self) -> &'static str { match self { Dest::Movies => "Movies", Dest::Shows => "Shows", Dest::Live => "Live TV", Dest::Library => "Library" } }
    fn home(self) -> Option<usize> { self.home_index() }
    pub fn home_index(self) -> Option<usize> { match self { Dest::Movies => Some(0), Dest::Shows => Some(1), _ => None } }
}

/// A title page, with what the server says about it once it arrives.
pub struct Open {
    pub card: Card,
    pub page: Option<TitlePage>,
    pub season: i64,
    pub guide: Vec<GuideEpisode>,
}

/// Something playing. The server plays it (`/api/stream`, fragmented MP4 from a point in the file), so a seek
/// starts a new stream there: `offset` is where the current one starts, and the time in the file is `offset` plus
/// the player's own time.
pub struct Play {
    /// None while the server looks at the file.
    pub player: Option<Player>,
    pub item: Playing,
    pub queue: Vec<Playing>,
    pub offset: f64,
    /// Seconds, from the server's probe; 0 until then.
    pub duration: f64,
    pub saved_at: f64,
    /// Controls show until this time (on the poll clock); moving the pointer brings them back.
    pub shown_until: f64,
    /// Where the seek bar is being dragged to.
    pub scrub: Option<f64>,
    pub error: Option<String>,
}

impl Play {
    pub fn time(&self) -> f64 { self.offset + self.player.as_ref().map(|p| p.time()).unwrap_or(0.0) }
    pub fn playing(&self) -> bool { self.player.as_ref().is_some_and(|p| p.is_playing()) }
    pub fn toggle(&mut self) {
        if let Some(p) = &self.player { if p.is_playing() { p.pause(); } else { p.play(); } }
    }
}

pub struct State {
    pub handle: AppHandle<State>,
    pub dest: Dest,
    pub query: TextEdit,
    pub searched: String,
    pub results: Option<Vec<Card>>,
    pub homes: [Option<Home>; 2],
    pub library: Option<Library>,
    pub watching: Vec<Watching>,
    /// The server: None while looking, Some(false) when it doesn't answer.
    pub server: Option<bool>,
    pub open: Vec<Open>,
    pub hero: [usize; 2],
    pub hero_at: f64,
    pub play: Option<Play>,
    pub images: Images,
    pub clock: f64,
    pub waker: Option<Waker>,
    pub fullscreen: bool,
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
    pub waves_time: rune::Live<f32>,
    /// The waves move until this time (seconds on `clock`), then rest so an idle window draws nothing.
    pub waves_until: f64,
    waves_last: f64,
    pub inks: [rune::Live<[f32; 4]>; 4],
    /// The UI's size, from the screen's width like the desktop app (1 to 1.4).
    pub zoom: f32,
}

/// Posters and backdrops by URL: fetched once each (natively from the server's /img cache), decoded by Rune.
pub struct Images {
    cache: Option<ImageCache>,
    slots: RefCell<HashMap<String, Option<Image>>>,
}

impl Images {
    /// The image at `url` when it's loaded; asks for it the first time.
    pub fn get(&self, handle: &AppHandle<State>, url: &str) -> Option<Image> {
        if let Some(slot) = self.slots.borrow().get(url) { return slot.clone(); }
        let cache = self.cache.as_ref()?;
        #[cfg(target_arch = "wasm32")]
        {
            let image = cache.url(url, 0.0, 2.0);
            self.slots.borrow_mut().insert(url.to_string(), Some(image.clone()));
            let _ = handle;
            return Some(image);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = cache;
            self.slots.borrow_mut().insert(url.to_string(), None);
            let key = url.to_string();
            net::image_bytes(handle, url.to_string(), move |s, bytes| {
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
    fn load_home(&mut self, i: usize) {
        let kind = if i == 1 { "shows" } else { "movies" };
        net::get(&self.handle, &format!("/api/home/{kind}"), move |s: &mut State, r: Result<Home, String>, _| match r {
            Ok(h) => { s.server = Some(true); if s.homes[i].as_ref() != Some(&h) { s.homes[i] = Some(h); } }
            Err(e) => { eprintln!("home: {e}"); if s.homes[i].is_none() { s.server = Some(false); } }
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

    pub fn select(&mut self, d: Dest, tx: &mut Tx) {
        self.stir(tx);
        self.dest = d;
        self.open.clear();
        self.query = TextEdit::new("");
        self.searched.clear();
        self.results = None;
        if let Some(i) = d.home() { self.load_home(i); }
        if d == Dest::Library { self.load_library(); }
        tx.scroll_to_y("page", 0.0);
    }

    pub fn open_card(&mut self, card: Card, tx: &mut Tx) {
        self.stir(tx);
        let tmdb = card.tmdb;
        let show = card.show;
        self.open.push(Open { card, page: None, season: 1, guide: vec![] });
        let depth = self.open.len();
        if let Some(id) = tmdb {
            let kind = if show { "show" } else { "movie" };
            net::get(&self.handle, &format!("/api/title/{kind}/{id}"), move |s: &mut State, r: Result<TitlePage, String>, _| {
                let Ok(page) = r else { return };
                let Some(open) = s.open.get_mut(depth - 1) else { return };
                let nothing = page.episodes.is_empty() && page.own.is_empty();
                // Open on the season you're up to.
                let eps = if !page.own.is_empty() { &page.own } else { &page.episodes };
                if let Some(e) = eps.iter().rev().find(|e| e.position.as_ref().is_some_and(|x| x.p > 0)) { open.season = e.season; }
                open.page = Some(page);
                if show && nothing { s.load_guide(depth - 1, 1); }
            });
        }
        tx.scroll_to_y("page", 0.0);
    }

    pub fn open_ref(&mut self, r: &TitleRef, tx: &mut Tx) {
        let card = Card { key: format!("{}:{}", if r.movie { "movie" } else { "show" }, r.tmdb), title: r.title.clone(), poster: r.poster.clone(),
            year: r.year, rating: r.rating, tmdb: Some(r.tmdb), show: !r.movie, ..Default::default() };
        self.open_card(card, tx);
    }

    pub fn load_guide(&mut self, at: usize, season: i64) {
        let Some(id) = self.open.get(at).and_then(|o| o.card.tmdb) else { return };
        if let Some(o) = self.open.get_mut(at) { o.season = season; }
        net::get(&self.handle, &format!("/api/season/{id}/{season}"), move |s: &mut State, r: Result<Vec<GuideEpisode>, String>, _| {
            if let (Ok(g), Some(o)) = (r, s.open.get_mut(at)) { o.guide = g; }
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
            Dest::Live => None,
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

    pub fn play(&mut self, item: Playing, queue: Vec<Playing>) {
        if let Some(old) = self.play.take().and_then(|p| p.player) { old.pause(); }
        let start = item.start.filter(|ms| *ms > 5_000).map(|ms| ms as f64 / 1000.0).unwrap_or(0.0);
        let key = item.media_key.clone();
        self.play = Some(Play { player: None, item, queue, offset: start, duration: 0.0, saved_at: self.clock, shown_until: self.clock + 3.0,
            scrub: None, error: None });
        net::get(&self.handle, &format!("/api/probe?k={}", enc(&key)), move |s: &mut State, r: Result<Probe, String>, _| {
            let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key) else { return };
            match r {
                Ok(probe) => {
                    p.duration = probe.duration;
                    let start = if start < probe.duration - 30.0 { start } else { 0.0 };
                    s.seek_to(start);
                }
                Err(e) => p.error = Some(format!("The server couldn't open this ({e}).")),
            }
        });
    }

    /// Plays from `at` seconds into the file: a new stream from the server, starting there.
    pub fn seek_to(&mut self, at: f64) {
        let waker = self.waker.clone();
        let Some(p) = &mut self.play else { return };
        let at = if p.duration > 0.0 { at.clamp(0.0, (p.duration - 2.0).max(0.0)) } else { at.max(0.0) };
        if let Some(old) = p.player.take() { old.pause(); }
        let player = Player::url(net::url(&format!("/api/stream?k={}&t={at:.1}", enc(&p.item.media_key))));
        if let Some(w) = waker { player.set_waker(w); }
        player.play();
        p.player = Some(player);
        p.offset = at;
        p.error = None;
    }

    pub fn stop(&mut self) {
        if let Some(p) = self.play.take() { save_position(&p); if let Some(pl) = p.player { pl.pause(); } }
        self.load_library();
        for i in 0..2 { if self.homes[i].is_some() { self.load_home(i); } }
    }

    pub fn next(&mut self) {
        let Some(p) = self.play.take() else { return };
        save_position(&p);
        if let Some(pl) = &p.player { pl.pause(); }
        let mut queue = p.queue;
        if queue.is_empty() { self.load_library(); return; }
        let item = queue.remove(0);
        self.play(item, queue);
    }
}

fn save_position(p: &Play) {
    let (t, d) = (p.time(), p.duration);
    if t < 5.0 || p.item.media_key.is_empty() { return; }
    net::post("/api/position", serde_json::json!({ "key": p.item.media_key, "p": (t * 1000.0) as i64, "d": (d * 1000.0) as i64 }).to_string());
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.clock = now;
    let mut changed = false;
    // The waves move on a 30 Hz clock that redraws only the background, not the view, and only for a few seconds
    // after something changes; their own clock stops while they rest, so they pick up where they stopped.
    let moving = s.play.is_none() && ui::waves_mode() == "live" && now < s.waves_until;
    if moving { s.waves_time.set(s.waves_time.get() + (now - s.waves_last).min(0.1) as f32); }
    s.waves_last = now;
    let art = s.current_art();
    if art != s.art {
        s.art = art.clone();
        if let Some(url) = art { s.tint(url); }
    }
    // Search as you type, a beat after the last key.
    let q = s.query.text.trim().to_string();
    if q != s.searched {
        s.searched = q.clone();
        if q.is_empty() { s.results = None; } else {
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
            if n > 1 { s.hero[i] = (s.hero[i] + 1) % n; changed = true; }
        }
    }
    if let Some(p) = &mut s.play {
        if now - p.saved_at > 10.0 { p.saved_at = now; save_position(p); }
        let state = p.player.as_ref().map(|pl| pl.state());
        if let Some(rune::PlayerState::Failed(e)) = &state { if p.error.is_none() { p.error = Some(format!("This didn't play: {e}")); } }
        let ended = matches!(state, Some(rune::PlayerState::Ended)) || (p.duration > 0.0 && p.time() >= p.duration - 0.5 && !p.playing() && p.player.is_some());
        if ended { s.next(); }
        tx.wake_after(std::time::Duration::from_millis(250));
        changed = true;
    } else if now < s.waves_until && ui::waves_mode() == "live" {
        tx.wake_after(std::time::Duration::from_millis(33));
    } else if s.open.is_empty() && s.dest.home().is_some() {
        // Asleep until the hero's next turn.
        tx.wake_after(std::time::Duration::from_secs_f64((s.hero_at + 14.05 - now).max(0.05)));
    }
    changed
}

pub fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    use rune::Key;
    if s.play.is_none() { s.stir(tx); }
    if s.play.is_some() {
        let p = s.play.as_mut().unwrap();
        p.shown_until = s.clock + 3.0;
        let t = p.time();
        match &ev.key {
            Key::Escape => { if s.fullscreen { s.fullscreen = false; tx.set_full_screen(false); } else { s.stop(); } return true; }
            Key::Text(k) if k == " " || k.eq_ignore_ascii_case("k") => { p.toggle(); return true; }
            Key::Text(k) if k.eq_ignore_ascii_case("f") => { s.fullscreen = !s.fullscreen; tx.set_full_screen(s.fullscreen); return true; }
            Key::Left => { s.seek_to(t - 10.0); return true; }
            Key::Right => { s.seek_to(t + 10.0); return true; }
            _ => return false,
        }
    }
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    match &ev.key {
        Key::Text(t) if ctrl && t.eq_ignore_ascii_case("f") => { tx.focus("search", true); true }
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
        s.waker = Some(waker);
    });
    spec.poll = Some(poll);
    let app = App::new(spec).titlebar(Titlebar::new(40.0)).on_key_capture(on_key)
        .on_focus(|s: &mut State, focused: bool, tx: &mut Tx| if focused && s.play.is_none() { s.stir(tx); });
    let handle = app.handle();
    let ready = handle.clone();
    app.init(move || State {
        handle,
        dest: Dest::Movies,
        query: TextEdit::new(""),
        searched: String::new(),
        results: None,
        homes: [None, None],
        library: None,
        watching: vec![],
        server: None,
        open: vec![],
        hero: [0, 0],
        hero_at: 0.0,
        play: None,
        images: Images { cache: None, slots: RefCell::new(HashMap::new()) },
        clock: 0.0,
        waker: None,
        fullscreen: false,
        lib_type: 0,
        lib_genre: None,
        lib_sort: 0,
        server_view: [false, false],
        menu: None,
        art: None,
        accents: HashMap::new(),
        waves_time: rune::Live::new(0.0),
        waves_until: 8.0,
        waves_last: 0.0,
        inks: std::array::from_fn(|_| rune::Live::new([0.0, 0.0, 0.0, 1.0])),
        zoom: 1.0,
    })
    .on_ready(move |_| {
        // The desktop app's scale: the screen's width over 1500 points, between 1 and 1.4.
        #[cfg(not(target_arch = "wasm32"))]
        let width = rune::displays().into_iter().find(|d| d.primary).map(|d| d.size.0 as f64 / d.scale.max(1.0));
        // In a browser: the screen's width in CSS pixels.
        #[cfg(target_arch = "wasm32")]
        let width = web_sys::window().and_then(|w| w.screen().ok()).and_then(|s| s.width().ok()).map(f64::from);
        let zoom = width.map(|w| (w / 1500.0).clamp(1.0, 1.4) as f32).unwrap_or(1.0);
        ready.update(move |s, tx| { tx.instant(); s.zoom = zoom; s.load_home(0); s.load_home(1); s.load_library(); })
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
