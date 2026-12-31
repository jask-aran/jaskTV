//! "Find more subtitles": the player's panel of what OpenSubtitles.com has for what's on ([`panel`]), its rows among the
//! player's other subtitles ([`rows`]), and its part of Settings, Playback ([`settings`]). What they say is found_subs.rs's.
use super::*;
use super::settings::{entry, inset, opener, small};
use super::shortcuts::video;
use crate::found_subs::{self, Found, Meta, Status, Track};
use std::sync::Arc;

fn credit_words() -> &'static str { crate::t!("Subtitles provided by OpenSubtitles.com") }
const SITE: &str = "https://opensubtitles.com";
fn told_words() -> &'static str { crate::t!("OpenSubtitles.com is told which title you’re watching, only when you look for subtitles") }
/// The one control the panel always has, so a remote is never left nowhere while the rest changes.
const TOP: &str = "find-subtitles-top";

fn available(s: &State) -> Option<&Status> { s.found_service.status.as_ref().filter(|x| x.available) }

/// One subtitle an add-on offers, as core's `/api/subtitles/addons` describes it. The URL stays in core: `id` is a
/// token that lives two minutes there.
#[derive(serde::Deserialize)]
struct OfferRow { id: String, language: String, name: String, addon: String }

#[cfg(test)]
thread_local! { static OFFER_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
impl Clone for OfferRow {
    fn clone(&self) -> Self {
        #[cfg(test)]
        OFFER_CLONES.with(|c| c.set(c.get() + 1));
        OfferRow { id: self.id.clone(), language: self.language.clone(), name: self.name.clone(), addon: self.addon.clone() }
    }
}

/// What add-ons offered for the copy playing, and how asking and fetching it went. Kept per copy: a new copy
/// asks afresh, nothing is asked before the Subtitles menu is opened, and core's two-minute tokens are renewed.
#[derive(Default)]
struct AddonOffers {
    of: String,
    asked: bool,
    /// When the last offer list arrived; core forgets its tokens two minutes later.
    asked_at: Option<rune::time::Instant>,
    /// When asking last failed; a short wait keeps a menu redrawn every frame from asking again and again.
    failed_at: Option<rune::time::Instant>,
    asking: bool,
    offers: Vec<OfferRow>,
    fetching: Option<String>,
    trouble: Option<String>,
    /// Which ask is current; a fetch leaves this alone so an ask's answer still lands while one is chosen.
    ask_seq: u64,
    /// Which fetch is current.
    fetch_seq: u64,
}

thread_local! {
    static ADDON_OFFERS: std::cell::RefCell<AddonOffers> = const {
        std::cell::RefCell::new(AddonOffers {
            of: String::new(), asked: false, asked_at: None, failed_at: None, asking: false, offers: Vec::new(),
            fetching: None, trouble: None, ask_seq: 0, fetch_seq: 0,
        })
    };
}

/// Core's offer tokens live two minutes; ask again once an answer is that old.
const ASK_AGAIN: std::time::Duration = std::time::Duration::from_secs(120);
/// A failed ask waits this long before the next try; long enough not to storm a server redrawn every frame.
const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

fn asked_fresh(asked: bool, at: Option<rune::time::Instant>, now: rune::time::Instant) -> bool {
    asked && at.is_some_and(|t| now.saturating_duration_since(t) < ASK_AGAIN)
}

fn retrying(failed_at: Option<rune::time::Instant>, now: rune::time::Instant) -> bool {
    failed_at.is_some_and(|t| now.saturating_duration_since(t) < RETRY_AFTER)
}

/// A get that tests intercept, so no request leaves the machine.
fn ask_get(handle: &rune::AppHandle<State>, path: &str, apply: impl FnOnce(&mut State, Result<serde_json::Value, String>) + Send + 'static) {
    let done = move |s: &mut State, r: Result<serde_json::Value, String>, _tx: &mut Tx| apply(s, r);
    #[cfg(test)]
    { let _ = handle; wire::push("GET", path.to_string(), String::new(), Box::new(done)); }
    #[cfg(not(test))]
    net::get(handle, path, done);
}

/// The post that fetches the one chosen. Also intercepted in tests.
fn ask_post(handle: &rune::AppHandle<State>, path: &str, body: String, apply: impl FnOnce(&mut State, Result<serde_json::Value, String>) + Send + 'static) {
    let done = move |s: &mut State, r: Result<serde_json::Value, String>, _tx: &mut Tx| apply(s, r);
    #[cfg(test)]
    { let _ = handle; wire::push("POST", path.to_string(), body, Box::new(done)); }
    #[cfg(not(test))]
    net::post_then(handle, path, body, done);
}

#[cfg(test)]
mod wire {
    use super::*;
    pub(super) struct Sent {
        pub method: &'static str,
        pub path: String,
        pub body: String,
        apply: Option<Box<dyn FnOnce(&mut State, Result<serde_json::Value, String>, &mut Tx)>>,
    }
    impl Sent {
        pub fn json(&self) -> serde_json::Value { serde_json::from_str(&self.body).expect("a JSON body") }
        pub fn answer(mut self, s: &mut State, tx: &mut Tx, result: Result<serde_json::Value, String>) {
            if let Some(f) = self.apply.take() { f(s, result, tx); }
        }
    }
    thread_local! { static SENT: std::cell::RefCell<Vec<Sent>> = const { std::cell::RefCell::new(Vec::new()) }; }
    pub(super) fn push(method: &'static str, path: String, body: String, apply: Box<dyn FnOnce(&mut State, Result<serde_json::Value, String>, &mut Tx)>) {
        SENT.with(|q| q.borrow_mut().push(Sent { method, path, body, apply: Some(apply) }));
    }
    pub(super) fn take() -> Vec<Sent> { SENT.with(|q| std::mem::take(&mut *q.borrow_mut())) }
}

// ---- what they do ---------------------------------------------------------------------------------------------------

/// The words of an answer that is a refusal, with core's short word for why.
fn refusal(r: &Result<serde_json::Value, String>) -> Option<(String, String)> {
    match r {
        Err(_) => Some((String::new(), crate::t!("That didn’t work. Try again.").into())),
        Ok(v) => v["error"].as_str().map(|e| (v["why"].as_str().unwrap_or("").to_string(), e.to_string())),
    }
}

fn metas(v: &serde_json::Value) -> Vec<Meta> { serde_json::from_value(v.clone()).unwrap_or_default() }

impl State {
    fn take_found_status(&mut self, v: &serde_json::Value) {
        if let Some(st) = serde_json::from_value::<Option<Status>>(v.clone()).ok().flatten() { self.found_service.status = Some(st); }
    }

    /// The player's, as long as it still plays the copy `of`.
    fn found_of(&mut self, of: &str) -> Option<&mut Found> { self.play.as_mut().map(|p| &mut p.found).filter(|f| f.of == of) }

    /// At every poll: a copy that has just begun gets the ones it had, and the engine's own stay off under them.
    pub(crate) fn tend_found_subtitles(&mut self) {
        let Some(p) = self.play.as_mut().filter(|p| !p.is_live()) else { return };
        if p.found.of != p.item.media_key {
            let of = p.item.media_key.clone();
            p.found = Found { of: of.clone(), ..Default::default() };
            net::get(&self.handle, &format!("/api/subtitles/kept?k={}", crate::enc(&of)), move |s: &mut State, r: Result<serde_json::Value, String>, _| {
                let Ok(v) = r else { return };
                s.take_found_status(&v["status"]);
                let Some(f) = s.found_of(&of) else { return };
                f.have = metas(&v["have"]);
                // One picked while this was on its way stays.
                if f.on.is_none() && f.getting.is_none() { if let Some(t) = Track::of(&v["track"]) { s.show_found_subtitles(t); } }
            });
            return;
        }
        if p.found.on.is_some() { if let Some(v) = video(p).filter(|v| v.subtitle_track() >= 0) { v.select_subtitle(-1); } }
    }

    fn show_found_subtitles(&mut self, track: Track) {
        let track = Arc::new(track);
        let Some(p) = &mut self.play else { return };
        (p.found.on, p.found.last) = (Some(track.clone()), Some(track));
        if let Some(v) = video(p) { v.select_subtitle(-1); }
        self.tell_subtitles();
    }

    /// `again`: C turns them on again. Not when others were chosen instead.
    pub(crate) fn drop_found_subtitles(&mut self, again: bool) {
        let Some(p) = &mut self.play else { return };
        if !again { p.found.last = None; }
        if p.found.on.take().is_none() { return; }
        let body = serde_json::json!({ "k": p.found.of, "file": null });
        net::post("/api/subtitles/choose", body.to_string());
        self.tell_subtitles();
    }

    /// C: off, and on again. What to say of it; None when it's the film's own that are meant.
    pub(crate) fn flip_found_subtitles(&mut self) -> Option<String> {
        let p = self.play.as_ref()?;
        if p.found.on.is_some() { self.drop_found_subtitles(true); return Some(crate::t!("Subtitles off").into()); }
        if video(p).is_some_and(|v| v.subtitle_track() >= 0) { return None; }
        let last = p.found.last.clone()?;
        let (body, said) = (serde_json::json!({ "k": p.found.of, "file": last.meta.file }), crate::tf!("chrome.subtitlesNamed", "name" => last.label()));
        net::post("/api/subtitles/choose", body.to_string());
        if let Some(p) = &mut self.play { p.found.on = Some(last); }
        self.tell_subtitles();
        Some(said)
    }

    /// Puts one on, fetching it when it isn't here.
    pub(crate) fn get_found_subtitles(&mut self, meta: Meta) {
        let Some(f) = self.play.as_mut().map(|p| &mut p.found) else { return };
        if f.getting.is_some() || f.on.as_ref().is_some_and(|t| t.meta.file == meta.file) { return; }
        (f.getting, f.trouble) = (Some(meta.file), None);
        let (of, mut body) = (f.of.clone(), serde_json::json!(meta));
        body["k"] = of.clone().into();
        net::post_then(&self.handle, "/api/subtitles/get", body.to_string(), move |s: &mut State, r, _| {
            let trouble = refusal(&r);
            let v = r.unwrap_or_default();
            s.take_found_status(&v["status"]);
            let Some(f) = s.found_of(&of) else { return };
            f.getting = None;
            f.trouble = trouble;
            if f.trouble.is_some() { return; }
            f.have = metas(&v["have"]);
            for row in f.rows.iter_mut().flatten().filter(|r| r.file == meta.file) { row.here = true; }
            if let Some(t) = Track::of(&v["track"]) { s.show_found_subtitles(t); }
        });
    }

    /// Fetches the one offer `id` chose and puts it on if core turns it into a track. A refusal leaves whatever
    /// track was on alone and says why inline.
    fn get_addon_offer(&mut self, of: &str, id: &str) {
        let seq = ADDON_OFFERS.with(|a| {
            let mut a = a.borrow_mut();
            if a.of != of || a.fetching.is_some() { return None; }
            a.fetching = Some(id.to_string());
            a.trouble = None;
            a.fetch_seq = a.fetch_seq.wrapping_add(1);
            Some(a.fetch_seq)
        });
        let Some(seq) = seq else { return };
        let (path_of, body) = (of.to_string(), serde_json::json!({ "k": of, "offer": id }).to_string());
        ask_post(&self.handle, "/api/subtitles/addons/get", body, move |s: &mut State, r: Result<serde_json::Value, String>| {
            if s.found_of(&path_of).is_none() {
                // The copy changed while this was on its way; let a later menu on the old copy ask again.
                ADDON_OFFERS.with(|a| {
                    let mut a = a.borrow_mut();
                    if a.fetch_seq == seq && a.of == path_of { a.fetching = None; }
                });
                return;
            }
            let trouble = refusal(&r);
            let v = r.unwrap_or_default();
            let track = if trouble.is_none() { Track::of(&v["track"]) } else { None };
            let expired = matches!(&trouble, Some((_, words)) if words.contains("expired"));
            let accepted = ADDON_OFFERS.with(|a| {
                let mut a = a.borrow_mut();
                if a.fetch_seq != seq || a.of != path_of { return false; }
                a.fetching = None;
                if expired { (a.asked, a.asked_at, a.failed_at) = (false, None, None); }
                a.trouble = match (trouble, track.is_some()) {
                    (Some((_, words)), _) => Some(words),
                    (None, true) => None,
                    (None, false) => Some(v["error"].as_str().filter(|e| !e.trim().is_empty()).unwrap_or(crate::t!("That subtitle couldn’t be fetched. Try again.")).to_string()),
                };
                true
            });
            if accepted { if let Some(t) = track { s.show_found_subtitles(t); } }
        });
    }

    /// Asks what there is for what's on.
    pub(crate) fn look_for_subtitles(&mut self) {
        let Some(p) = &mut self.play else { return };
        let (i, f) = (&p.item, &mut p.found);
        let show = i.show || i.season.is_some();
        let name = if show { i.subtitle.as_deref().unwrap_or(&i.title) } else { &i.title };
        let mut path = format!("/api/subtitles/find?k={}&title={}", crate::enc(&f.of), crate::enc(name));
        for (k, n) in [("tmdb", i.tmdb), ("s", i.season), ("e", i.episode)] { if let Some(n) = n { path += &format!("&{k}={n}"); } }
        if show { path += "&show=1"; }
        (f.looking, f.trouble, f.rows) = (true, None, None);
        f.asked += 1;
        let (of, asked) = (f.of.clone(), f.asked);
        net::get(&self.handle, &path, move |s: &mut State, r: Result<serde_json::Value, String>, _| {
            let trouble = refusal(&r);
            let v = r.unwrap_or_default();
            s.take_found_status(&v["status"]);
            let Some(f) = s.found_of(&of).filter(|f| f.asked == asked) else { return };
            f.looking = false;
            f.by_name = v["by_name"] == true;
            if trouble.is_none() { f.rows = Some(metas(&v["rows"])); }
            f.trouble = trouble;
        });
    }

    /// Core's part of it: "set", "sign-in", "sign-out". `then` once it's done.
    fn found_service_action(&mut self, action: &'static str, body: serde_json::Value, then: fn(&mut State)) {
        if self.found_service.busy { return; }
        (self.found_service.busy, self.found_service.note) = (true, None);
        net::post_then(&self.handle, &format!("/api/subtitles/{action}"), body.to_string(), move |s: &mut State, r, _| {
            s.found_service.busy = false;
            match (refusal(&r), r) {
                (Some((_, words)), _) => {
                    s.found_service.note = Some(words.clone());
                    if let Some(p) = &mut s.play { p.found.trouble = Some((String::new(), words)); }
                }
                (None, Ok(v)) => { s.take_found_status(&v); then(s); }
                _ => {}
            }
        });
    }

    pub(crate) fn load_found_service(&mut self) {
        net::get(&self.handle, "/api/subtitles", |s: &mut State, r: Result<serde_json::Value, String>, _| if let Ok(v) = r { s.take_found_status(&v); });
    }

    fn sign_in_to_subtitles(&mut self) {
        let body = serde_json::json!({ "username": self.found_service.user.text.trim(), "password": self.found_service.password.text });
        self.found_service_action("sign-in", body, |s| {
            s.found_service.password = rune::TextEdit::new("").secure();
            s.settings_form = None;
        });
    }

    /// The panel's top button: turns it on, chooses the languages, or ends choosing them.
    fn found_top(&mut self) {
        let Some(st) = self.found_service.status.clone() else { return };
        if !st.on { self.found_service_action("set", serde_json::json!({ "on": true }), State::look_for_subtitles); return; }
        let Some(p) = &mut self.play else { return };
        match p.found.choosing.take() {
            None => p.found.choosing = Some(st.languages),
            Some(to) if to.is_empty() || to == st.languages => {}
            Some(to) => self.found_service_action("set", serde_json::json!({ "languages": to }), State::look_for_subtitles),
        }
    }
}

/// Opens the panel in place of the list of tracks, and looks.
pub(super) fn open_panel(s: &mut State, tx: &mut Tx) {
    let clock = s.clock;
    let on = available(s).is_some_and(|x| x.on);
    let Some(p) = &mut s.play else { return };
    p.close_panels();
    p.player_menu = Some(PlayerMenu::FindSubtitles);
    p.shown_until = clock + 3.0;
    (p.found.choosing, p.found.trouble) = (None, None);
    let look = on && p.found.rows.is_none();
    if look { s.look_for_subtitles(); }
    if on_tv() || tx.focus_visible() { tx.focus_when_shown(TOP, true); }
}

// ---- what they look like ----------------------------------------------------------------------------------------------

fn sizes() -> (f32, f32) { if on_tv() { (tv_metrics::PLAYER_TIME, tv_metrics::CAPTION) } else { (14.0, 12.0) } }

/// A row of a player's list: a tick when it's on, its words, and what there is to know of it.
fn line(key: String, on: bool, words: &str, under: &[String]) -> El {
    let (size, less) = sizes();
    let mut said = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(label(words, size, 500.0, Color::WHITE).wrap().max_lines(2));
    for u in under.iter().filter(|u| !u.is_empty()) { said = said.child(label(u.clone(), less, 400.0, white(0.65)).wrap().max_lines(2)); }
    row().key(key).w_full().items_center().px(if on_tv() { 15.0 } else { 18.0 }).py(if on_tv() { 8.0 } else { 9.0 })
        .cursor(Cursor::Pointer).hover_fill(white(0.1)).tv().tv_inner_ring()
        .child(label(if on { "✓" } else { "" }, if on_tv() { 14.0 } else { 16.0 }, 600.0, Color::WHITE).w(if on_tv() { 22.0 } else { 26.0 }))
        .child(said)
}

/// Those that are here for this copy, and the way to more: the end of the player's Subtitles list.
#[cfg_attr(not(engine), allow(dead_code))]
pub(super) fn rows(s: &State, p: &Play) -> Vec<El> {
    if p.is_live() { return vec![]; }
    let f = &p.found;
    let mut out: Vec<El> = f.have.iter().map(|m| {
        let (on, meta) = (f.on.as_ref().is_some_and(|t| t.meta.file == m.file), m.clone());
        line(format!("found-{}", m.file), on, &found_subs::language(&m.language), &["OpenSubtitles".into(), m.name.clone()])
            .on_press(move |s: &mut State| {
                s.get_found_subtitles(meta.clone());
                if let Some(p) = &mut s.play { p.player_menu = None; p.shown_until = s.clock + 3.0; }
            })
    }).collect();
    if available(s).is_some() {
        out.push(line("find-subtitles".into(), false, crate::t!("Find more subtitles"), &[]).on_press(|s: &mut State, tx: &mut Tx| open_panel(s, tx))
            .child(label("›", if on_tv() { 14.0 } else { 16.0 }, 600.0, white(0.7))));
    }
    // Add-on subtitles: asked when this menu is opened, never before; nothing shown when none offered one.
    if let Some(section) = addon_rows(s, p) { out.extend(section); }
    out
}

/// Asks the installed add-ons' manifests what subtitles they have for the copy `of`. Only called when the
/// Subtitles menu is opened; the answer is kept per copy until its core tokens are two minutes old.
fn ask_addon_offers(handle: &rune::AppHandle<State>, of: &str) {
    let now = rune::time::Instant::now();
    let seq = ADDON_OFFERS.with(|a| {
        let mut a = a.borrow_mut();
        if a.of != of {
            // Counters carry on across copies, so an old copy's late reply can never match a new ask on it.
            let (ask_seq, fetch_seq) = (a.ask_seq, a.fetch_seq);
            *a = AddonOffers { of: of.to_string(), ask_seq, fetch_seq, ..Default::default() };
        }
        if a.asking || a.fetching.is_some() { return None; }
        if asked_fresh(a.asked, a.asked_at, now) || retrying(a.failed_at, now) { return None; }
        if a.asked {
            a.asked = false;
            a.asked_at = None;
        }
        a.asking = true;
        a.ask_seq = a.ask_seq.wrapping_add(1);
        Some(a.ask_seq)
    });
    let Some(seq) = seq else { return };
    let (path_of, path) = (of.to_string(), format!("/api/subtitles/addons?k={}", crate::enc(of)));
    ask_get(handle, &path, move |_s: &mut State, r: Result<serde_json::Value, String>| {
        let offers = match &r {
            Ok(v) if v.get("error").is_none() => serde_json::from_value::<Vec<OfferRow>>(v["offers"].clone()).ok(),
            _ => None,
        };
        let trouble = refusal(&r).map(|(_, words)| words)
            .or_else(|| offers.is_none().then(|| crate::t!("That didn’t work. Try again.").to_string()));
        ADDON_OFFERS.with(|a| {
            let mut a = a.borrow_mut();
            if a.ask_seq != seq || a.of != path_of { return; }
            a.asking = false;
            match (trouble, offers) {
                (None, Some(offers)) => {
                    a.asked = true;
                    a.asked_at = Some(rune::time::Instant::now());
                    a.failed_at = None;
                    a.offers = offers;
                    a.trouble = None;
                }
                (trouble, _) => {
                    // A failed ask keeps the offers already shown, says why, and is not remembered as fresh.
                    (a.asked, a.asked_at, a.failed_at) = (false, None, Some(rune::time::Instant::now()));
                    a.trouble = Some(trouble.unwrap_or_else(|| crate::t!("That didn’t work. Try again.").to_string()));
                }
            }
        });
    });
}

fn addon_rows(s: &State, p: &Play) -> Option<Vec<El>> {
    ask_addon_offers(&s.handle, &p.found.of);
    ADDON_OFFERS.with(|a| {
        let a = a.borrow();
        if a.offers.is_empty() && a.fetching.is_none() && a.trouble.is_none() { return None; }
        let mut out = vec![label(crate::t!("Add-on subtitles"), lines_size(), 600.0, white(0.6)).px(if on_tv() { 15.0 } else { 18.0 }).pt(8.0).pb(2.0)];
        for o in &a.offers {
            let (of, id) = (p.found.of.clone(), o.id.clone());
            let on = p.found.on.as_ref().is_some_and(|t| t.meta.file == 0 && t.meta.name == o.name && t.meta.language == o.language);
            let under = [o.addon.clone(), found_subs::language(&o.language)];
            let shown = if o.name.is_empty() { found_subs::language(&o.language) } else { o.name.clone() };
            out.push(line(format!("addon-offer-{}", o.id), on, &shown, &under).on_press(move |s: &mut State| s.get_addon_offer(&of, &id)));
        }
        if a.fetching.is_some() {
            out.push(row().px(if on_tv() { 15.0 } else { 18.0 }).py(6.0).child(label(crate::t!("Fetching…"), lines_size(), 500.0, white(0.8))));
        }
        if let Some(words) = &a.trouble {
            out.push(row().px(if on_tv() { 15.0 } else { 18.0 }).py(6.0).child(label(words.clone(), lines_size(), 500.0, c(0xFF9A8A)).wrap()));
        }
        Some(out)
    })
}

fn lines_size() -> f32 { if on_tv() { tv_metrics::PLAYER_TIME } else { 14.0 } }

/// The credit OpenSubtitles asks for where its subtitles are looked for. A TV has no browser to follow it in.
fn credit() -> El {
    let words = label(credit_words(), sizes().1, 400.0, white(0.6)).wrap();
    if on_tv() { return words; }
    el().key("find-subtitles-credit").child(words).cursor(Cursor::Pointer).on_press(|_: &mut State, tx: &mut Tx| { let _ = tx.open_url(SITE); })
}

/// At the top right, as the Subtitles panel is, so what is picked can be seen at the foot.
pub(super) fn panel(s: &State, p: &Play, w: f32, h: f32, pad_t: f32, pad_l: f32, pad_r: f32) -> Option<El> {
    let st = available(s)?;
    let (f, tv) = (&p.found, on_tv());
    let (size, less) = sizes();
    let said = |words: &str| label(words.to_string(), size, 400.0, white(0.8)).wrap();
    let side = if tv { 15.0 } else { 18.0 };
    let top = match (&f.choosing, st.on) { (_, false) => crate::t!("Turn on").to_string(), (Some(_), _) => crate::t!("Done").into(), _ => st.languages.iter().map(|l| found_subs::language(l)).collect::<Vec<_>>().join(", ") };
    let mut head = col().w_full().px(side).gap(if tv { 8.0 } else { 9.0 }).child(label(crate::t!("Find more subtitles"), if tv { 15.0 } else { 16.0 }, 700.0, Color::WHITE)).child(credit());
    if !st.on { head = head.child(said(told_words())); }
    let mut go = button(TOP, &top, |s, _| s.found_top()).autofocus();
    if st.on && f.choosing.is_none() { go = go.label(crate::tf!("chrome.languagesList", "list" => &top)).help(crate::t!("Languages")); }
    head = head.child(row().w_full().child(go));

    let mut list: Vec<El> = Vec::new();
    let note = |words: &str| inset(said(words));
    if let Some(chosen) = f.choosing.as_ref().filter(|_| st.on) {
        if chosen.len() >= found_subs::MOST { list.push(note(&crate::tf!("chrome.upToLanguages", "count" => found_subs::MOST))); }
        let mut all: Vec<(String, &'static str)> = found_subs::LANGUAGES.iter().map(|c| (found_subs::language(c), *c)).collect();
        all.sort();
        list.extend(all.into_iter().map(|(name, code)| {
            line(format!("language-{code}"), chosen.iter().any(|c| c == code), &name, &[]).on_press(move |s: &mut State| {
                let Some(chosen) = s.play.as_mut().and_then(|p| p.found.choosing.as_mut()) else { return };
                match chosen.iter().position(|c| c == code) { Some(i) => { chosen.remove(i); } None if chosen.len() < found_subs::MOST => chosen.push(code.into()), None => {} }
            })
        }));
    } else if let (false, Some((_, words))) = (st.on, &f.trouble) {
        list.push(note(words));
    } else if st.on {
        if let Some((why, words)) = &f.trouble {
            list.push(note(words));
            // There's no signing in with a film on: the fields are in Settings.
            if matches!(why.as_str(), "limit-sign-in" | "sign-in") { list.push(note(crate::t!("You sign in under Settings, Playback."))); }
        }
        if f.looking { list.push(note(crate::t!("Looking…"))); }
        if f.by_name && f.rows.as_ref().is_some_and(|r| !r.is_empty()) { list.push(note(crate::t!("Found by name, so some may be for another title."))); }
        match &f.rows {
            Some(r) if r.is_empty() => list.push(note(if st.languages.len() > 1 { crate::t!("There are none in these languages.") } else { crate::t!("There are none in this language.") })),
            None if !f.looking => list.push(row().px(side).py(6.0).child(button("find-subtitles-again", crate::t!("Look again"), |s, _| s.look_for_subtitles()))),
            _ => {}
        }
        let several = f.rows.iter().flatten().any(|r| f.rows.iter().flatten().next().is_some_and(|x| x.language != r.language));
        let mut of = "";
        for m in f.rows.iter().flatten() {
            if several && of != m.language {
                of = &m.language;
                list.push(label(found_subs::language(of), less, 600.0, white(0.6)).px(side).pt(10.0).pb(4.0));
            }
            let (on, meta) = (f.on.as_ref().is_some_and(|t| t.meta.file == m.file), m.clone());
            let marks = if f.getting == Some(m.file) { crate::t!("Getting it…").to_string() } else { m.marks().join(" · ") };
            let name = if m.name.is_empty() { found_subs::language(&m.language) } else { m.name.clone() };
            list.push(line(format!("found-{}", m.file), on, &name, &[marks]).on_press(move |s: &mut State| s.get_found_subtitles(meta.clone())));
        }
        if let Some(left) = st.left { list.push(inset(label(left_words(left), less, 400.0, white(0.6)))); }
    }
    let wide = (w - pad_l - pad_r).min(if tv { 380.0 } else { 420.0 });
    let from = pad_t + if tv { 20.0 } else { 14.0 };
    Some(player_panel(col().key("find-subtitles-panel").w(wide).radius(if tv { 15.0 } else { 18.0 }))
        .pin(None, Some(from), Some(pad_r), None)
        .role("dialog").label(crate::t!("Find more subtitles")).lang(crate::i18n::tag())
        .modal(true, |s: &mut State| if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; })
        .directional_focus()
        .child(col().key("find-subtitles-list").w_full().min_h(0.0).max_h((h - from - 24.0).max(120.0)).scroll(ScrollSpec::default()).scroll_margin(12.0).py(14.0).gap(8.0).child(head).child(col().w_full().children(list))))
}

fn left_words(left: i64) -> String {
    match left { 0 => crate::t!("chrome.downloadsLeftZero").into(), n => crate::tp!("chrome.downloadsLeft", n.max(0) as u64) }
}

/// Settings, Playback. None in a build that can't use it.
pub(super) fn settings(s: &State) -> Option<El> {
    let st = available(s)?;
    let mut rows = vec![setting(crate::t!("Find more subtitles"), Some(told_words()), toggle("found-subtitles", crate::t!("Find more subtitles"), st.on, |s, _| {
        let on = s.found_service.status.as_ref().is_some_and(|x| x.on);
        s.found_service_action("set", serde_json::json!({ "on": !on }), |_| ());
    }))];
    if st.on {
        if st.username.is_empty() {
            rows.push(setting(crate::t!("Your OpenSubtitles account"), Some(crate::t!("More downloads a day. Free at opensubtitles.com")), opener("subtitles-account", s, crate::t!("Sign in"))));
        } else {
            let mut about = st.username.clone();
            if st.refused { about += &format!(" · {}", crate::t!("It doesn’t take this login any more")); } else if let Some(left) = st.left { about += &format!(" · {}", left_words(left)); }
            rows.push(setting(crate::t!("Your OpenSubtitles account"), Some(&about), button("subtitles-sign-out", crate::t!("Sign out"), |s, _| s.found_service_action("sign-out", serde_json::json!({}), |_| ()))));
        }
        if s.settings_form == Some("subtitles-account") && st.username.is_empty() {
            rows.push(inset(row().w_full().child(text_field(&s.found_service.user, "opensubtitles-user", crate::t!("OpenSubtitles username"), |s| &mut s.found_service.user))));
            rows.push(entry(text_field(&s.found_service.password, "opensubtitles-password", crate::t!("OpenSubtitles password"), |s| &mut s.found_service.password),
                main_button("subtitles-sign-in", crate::t!("Sign in"), |s, _| s.sign_in_to_subtitles())));
        }
    }
    if let Some(note) = &s.found_service.note { rows.push(inset(small(note.clone()))); }
    rows.push(inset(credit()));
    Some(section("OpenSubtitles", rows))
}

#[cfg(all(test, not(engine)))]
#[path = "find_subs_tests.rs"]
mod tests;
