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
    fn home(self) -> Option<usize> { match self { Dest::Movies => Some(0), Dest::Shows => Some(1), _ => None } }
}

/// A title page, with what the server says about it once it arrives.
pub struct Open {
    pub card: Card,
    pub page: Option<TitlePage>,
    pub season: i64,
    pub guide: Vec<GuideEpisode>,
}

/// Something playing: the player, what it is, and what comes after it.
pub struct Play {
    pub player: Player,
    pub item: Playing,
    pub queue: Vec<Playing>,
    pub saved_at: f64,
    pub seeked: bool,
    /// Controls show until this time (on the poll clock); moving the pointer brings them back.
    pub shown_until: f64,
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

    pub fn select(&mut self, d: Dest, tx: &mut Tx) {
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

    pub fn back(&mut self, tx: &mut Tx) {
        self.open.pop();
        tx.scroll_to_y("page", 0.0);
    }

    pub fn play(&mut self, item: Playing, queue: Vec<Playing>) {
        let player = Player::url(net::url(&item.url));
        if let Some(w) = &self.waker { player.set_waker(w.clone()); }
        player.play();
        self.play = Some(Play { player, item, queue, saved_at: self.clock, seeked: false, shown_until: self.clock + 3.0 });
    }

    pub fn stop(&mut self) {
        if let Some(p) = self.play.take() { save_position(&p); p.player.pause(); }
        self.load_library();
        for i in 0..2 { if self.homes[i].is_some() { self.load_home(i); } }
    }

    pub fn next(&mut self) {
        let Some(p) = self.play.take() else { return };
        save_position(&p);
        p.player.pause();
        let mut queue = p.queue;
        if queue.is_empty() { self.load_library(); return; }
        let item = queue.remove(0);
        self.play(item, queue);
    }
}

fn save_position(p: &Play) {
    let (t, d) = (p.player.time(), p.player.duration().unwrap_or(0.0));
    if t < 5.0 || p.item.media_key.is_empty() { return; }
    net::post("/api/position", serde_json::json!({ "key": p.item.media_key, "p": (t * 1000.0) as i64, "d": (d * 1000.0) as i64 }).to_string());
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.clock = now;
    let mut changed = false;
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
        // Resume where you were, once the file has opened.
        if !p.seeked && p.player.duration().is_some() {
            p.seeked = true;
            if let Some(ms) = p.item.start.filter(|ms| *ms > 5_000) { p.player.seek(ms as f64 / 1000.0); }
        }
        if now - p.saved_at > 10.0 { p.saved_at = now; save_position(p); }
        let ended = p.player.duration().is_some_and(|d| d > 0.0 && p.player.time() >= d - 0.5) && !p.player.is_playing();
        if ended { s.next(); }
        tx.wake_after(std::time::Duration::from_millis(250));
        changed = true;
    } else {
        tx.wake_after(std::time::Duration::from_millis(400));
    }
    changed
}

pub fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    use rune::Key;
    if let Some(p) = &mut s.play {
        p.shown_until = s.clock + 3.0;
        match &ev.key {
            Key::Escape => { if s.fullscreen { s.fullscreen = false; tx.set_full_screen(false); } else { s.stop(); } return true; }
            Key::Text(t) if t == " " || t.eq_ignore_ascii_case("k") => { if p.player.is_playing() { p.player.pause(); } else { p.player.play(); } return true; }
            Key::Text(t) if t.eq_ignore_ascii_case("f") => { s.fullscreen = !s.fullscreen; tx.set_full_screen(s.fullscreen); return true; }
            Key::Left => { p.player.seek((p.player.time() - 10.0).max(0.0)); return true; }
            Key::Right => { p.player.seek(p.player.time() + 10.0); return true; }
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
        s.images.cache = Some(ImageCache::new(waker.clone()));
        s.waker = Some(waker);
    });
    spec.poll = Some(poll);
    let app = App::new(spec).titlebar(Titlebar::new(40.0)).on_key_capture(on_key);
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
    })
    .on_ready(move |_| ready.update(|s, tx| { tx.instant(); s.load_home(0); s.load_home(1); s.load_library(); }))
    .run();
}
