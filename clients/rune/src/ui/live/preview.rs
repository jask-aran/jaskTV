//! A live game's picture, playing muted in its card before it's opened. It's asked for by a press and lasts under a
//! minute: an account often has one connection, and whoever is watching on another device needs it. Only where the
//! player draws into the page; Android's plays behind the whole app.
use super::*;
use crate::t;

/// How long one runs, in seconds.
const LASTS: f64 = 45.0;
/// Copies tried before saying none has a picture.
const TRIES: usize = 4;
/// Wait after a player stops before asking the provider again, so its closed connection is counted first.
const AFTER_CLOSE: f64 = 0.7;

#[derive(Clone, Debug, PartialEq)]
struct Ask { id: u64, key: String }

pub(super) struct Preview {
    /// The game it's for, and its streams still to try after the one opening.
    event: String,
    rest: Vec<String>,
    /// The playlist found to have nothing else open, until its stream opens, and whether one was in use.
    free: String,
    in_use: bool,
    /// Whether a stream has been opened already.
    tried: bool,
    /// The stream being shown, as the player names it.
    #[cfg_attr(not(engine), allow(dead_code))]
    media_key: String,
    until: f64,
    /// Why there's nothing to see.
    note: Option<&'static str>,
    /// The idle question waiting for its answer.
    ask: Option<Ask>,
    /// When to try again after the previous player stopped.
    retry_at: f64,
    #[cfg(engine)]
    video: Option<Box<dyn crate::backend::Backend>>,
}

/// What a preview does next.
#[derive(Debug, PartialEq)]
enum Next { Ask(String), Open(String), GiveUp }

/// Each playlist is its own account, and one stream of it may be all it allows: it's asked about before each of its
/// streams opens, not only the first of its playlist's. An idle answer is used once.
fn next(rest: &mut Vec<String>, free: &mut String) -> Next {
    match rest.first() {
        None => Next::GiveUp,
        Some(k) if playlist(k) != free => Next::Ask(k.clone()),
        Some(_) => { *free = String::new(); Next::Open(rest.remove(0)) }
    }
}

fn playlist(key: &str) -> &str { key.split('|').next().unwrap_or("") }

/// A fresh id for each idle question, so an earlier attempt's answer can't land on a later one.
fn next_attempt() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Any engine that draws into the page can show a preview; Android's picture is behind the whole app.
fn preview_platform(engine: bool, android: bool) -> bool { engine && !android }

pub(super) fn can_preview() -> bool { preview_platform(cfg!(engine), cfg!(target_os = "android")) }

impl Preview {
    fn new(event: &str, keys: Vec<String>) -> Preview {
        Preview {
            event: event.to_string(), rest: keys, free: String::new(), in_use: false, tried: false, media_key: String::new(), until: f64::MAX, note: None,
            ask: None, retry_at: 0.0,
            #[cfg(engine)]
            video: None,
        }
    }

    /// Takes an idle reply only if it answers this preview's current question for this key.
    fn reply(&mut self, id: u64, key: &str, idle: bool) -> bool {
        if !self.ask.as_ref().is_some_and(|a| a.id == id && a.key == key) { return false; }
        self.ask = None;
        if idle { self.free = playlist(key).to_string(); } else {
            self.in_use = true;
            let pl = playlist(key);
            self.rest.retain(|k| playlist(k) != pl);
        }
        true
    }
}

/// Whether a preview is still on the card it was started from. The week's panel is only open in the week for a game
/// with room for it; the game page has its own card.
fn preview_visible(dest_live: bool, page_shown: bool, playing: bool, minimized: bool, view: &View, span: Span, chosen: Option<&str>, card_present: bool, in_place: bool, event: &str) -> bool {
    if !dest_live || !page_shown || playing || minimized || !card_present { return false; }
    match view {
        View::Game(id) => id.as_str() == event,
        View::Sport => span == Span::Week && chosen == Some(event) && in_place,
        _ => false,
    }
}

/// Whether nothing covers the Live page: no page, search or collection, and no panel, sheet, menu or dialog on top.
fn page_shown(s: &State) -> bool {
    let clear = s.open.is_empty() && !crate::ui::searching(s) && s.personal_collection.is_none() && !s.show_sign_in && !s.welcome_shown()
        && !s.downloads_open && !s.syncing_open && !s.account_open && !s.files_open()
        && !s.scanning_qr && !s.tv_typing() && !s.keys.list
        && s.menu.is_none() && s.live.sheet.is_none() && s.pin_entry.is_none() && s.tv_context.is_none()
        && !s.asking() && s.taken.is_none() && !s.show_sources_open && !s.show_season_download_open;
    #[cfg(linked)]
    let clear = clear && !s.devices.open && !s.devices.covers();
    clear
}

fn shown_in(s: &State) -> bool {
    let Some(p) = &s.live.preview else { return false };
    let event = s.live.event(&p.event);
    let in_place = event.is_some_and(|e| s.live.is_open(s.live_width(), e));
    preview_visible(s.dest.is_live_page(), page_shown(s), s.play.is_some(), s.handle.is_minimized() == Some(true), &s.live.view, s.live.span, s.live.chosen.as_deref(), event.is_some(), in_place, &p.event)
}

impl Guide {
    /// Ends the preview, and so its connection, when another page or search covers the Live page.
    pub(crate) fn clear_preview(&mut self) { self.preview = None; }

    /// Ends the preview. Its player, when it's showing just what is about to play.
    #[cfg(engine)]
    pub(crate) fn take_preview(&mut self, media_key: &str) -> Option<Box<dyn crate::backend::Backend>> {
        let p = self.preview.take()?;
        p.video.filter(|v| p.media_key == media_key && v.failed().is_none())
    }

    /// Takes a preview off the page with its key and player, so a chooser can reuse it or drop it; none when there
    /// was no preview or it had not opened yet.
    #[cfg(engine)]
    pub(crate) fn lift_preview(&mut self) -> Option<(String, Box<dyn crate::backend::Backend>)> {
        let p = self.preview.take()?;
        Some((p.media_key, p.video?))
    }

    /// Test stand-in for a preview already showing `media_key` with `video`; true while it still has a player.
    #[cfg(all(test, engine))]
    pub(crate) fn test_preview(&mut self, media_key: &str, video: Box<dyn crate::backend::Backend>) {
        let mut p = Preview::new("test", Vec::new());
        p.media_key = media_key.to_string();
        p.video = Some(video);
        p.until = f64::MAX;
        self.preview = Some(p);
    }
    #[cfg(all(test, engine))]
    pub(crate) fn test_preview_live(&self) -> bool { self.preview.as_ref().is_some_and(|p| p.video.is_some()) }

    fn previews(&self, e: &Event) -> Option<&Preview> { self.preview.as_ref().filter(|p| p.event == e.id) }
}

impl State {
    fn start_preview(&mut self, event: &str) {
        let Some(e) = self.live.event(event) else { return };
        let Some(mut keys) = e.best().map(|w| w.keys.iter().take(2).cloned().collect::<Vec<_>>()) else { return };
        keys.extend(sport::others(e, &keys).into_iter().map(|x| x.1));
        if keys.is_empty() { return; }
        self.live.preview = Some(Preview::new(event, keys.into_iter().take(TRIES).collect()));
        self.next_preview();
    }

    /// Whether a stream's playlist has nothing else open; then its streams are tried, or passed over.
    fn ask_preview(&mut self, key: String) {
        let Some(p) = &mut self.live.preview else { return };
        let id = next_attempt();
        p.ask = Some(Ask { id, key: key.clone() });
        p.until = f64::MAX;
        p.retry_at = 0.0;
        let event = p.event.clone();
        net::get(&self.handle, &format!("/api/live/idle?k={}", crate::enc(&key)), move |s, r: Result<Idle, String>, tx| {
            // Closed, replaced by another game, or replaced by another try of this one.
            let accepted = s.live.preview.as_mut().is_some_and(|p| p.event == event && p.reply(id, &key, r.is_ok_and(|x| x.idle)));
            if !accepted { return; }
            // The card went while the answer was on its way: nobody wants a stream opened for it.
            if !shown_in(s) { s.live.preview = None; tx.animated(); return; }
            s.next_preview();
            tx.wake_after(Duration::from_millis(250));
            tx.instant();
        });
    }

    /// Opens the next of the preview's streams, or says why there's nothing to see.
    fn next_preview(&mut self) {
        let clock = self.clock;
        let Some(p) = &mut self.live.preview else { return };
        #[cfg(engine)]
        { p.video = None; }
        p.ask = None;
        p.retry_at = 0.0;
        let key = match next(&mut p.rest, &mut p.free) {
            Next::Ask(key) => return self.ask_preview(key),
            Next::Open(key) => key,
            Next::GiveUp => {
                (p.note, p.until) = (Some(if p.in_use { t!("Your stream is in use, or one has only just closed") } else { t!("No picture from this channel right now") }), clock + 6.0);
                return;
            }
        };
        p.media_key = format!("live|{key}");
        p.until = clock + LASTS;
        #[cfg_attr(not(engine), allow(unused_variables))]
        let again = std::mem::replace(&mut p.tried, true);
        #[cfg(engine)]
        {
            let mut prefs = self.prefs.clone();
            prefs.volume = 0.0;
            // A little after a copy that wouldn't open, whose connection has to close first.
            let video = crate::backend::open(net::url(&format!("/api/direct?k={}", crate::enc(&p.media_key))), 0.0, self.waker.clone(), prefs, Duration::from_millis(if again { 700 } else { 0 }));
            video.set_volume(0.0);
            p.video = Some(video);
        }
    }

    /// Ends the preview when its time is up or its card is gone, and moves on from a stream that won't open.
    pub(crate) fn poll_preview(&mut self, tx: &mut Tx) -> bool {
        if self.live.preview.is_some() && !shown_in(self) { self.live.preview = None; tx.animated(); return true; }
        let Some(p) = &self.live.preview else { return false };
        let (until, retry) = (p.until, p.retry_at);
        if self.clock > until { self.live.preview = None; tx.animated(); return true; }
        if self.clock < retry {
            tx.wake_after(Duration::from_millis(((retry - self.clock) * 1000.0).ceil().clamp(1.0, 1_000.0) as u64));
            return false;
        }
        if retry > 0.0 {
            if let Some(p) = self.live.preview.as_mut() { p.retry_at = 0.0; }
            self.next_preview();
            return true;
        }
        tx.wake_after(Duration::from_millis(500));
        #[cfg(engine)]
        {
            let ended = self.live.preview.as_ref().and_then(|p| p.video.as_ref()).map(|v| {
                // A clip the provider plays where nothing is on: remembered, for this game's streams and the next one's.
                let why = if v.loading() { "" } else if crate::stand_in_clip(v.duration()) { "clip" } else if v.black() { "black" } else { "" };
                let stop = !why.is_empty() || v.failed().is_some() || v.ended() || v.open_timed_out();
                (why, stop)
            });
            if let Some((why, true)) = ended {
                let key = self.live.preview.as_ref().map(|p| p.media_key.clone()).unwrap_or_default();
                if !why.is_empty() { if let Some(k) = key.strip_prefix("live|") { net::post("/api/live/seen", serde_json::json!({ "key": k, "ok": false, "why": why }).to_string()); } }
                // Drop the player's connection first; the next idle check runs after the provider has had time to count it closed.
                if let Some(p) = self.live.preview.as_mut() { p.video = None; p.retry_at = self.clock + AFTER_CLOSE; p.until = p.until.max(self.clock + AFTER_CLOSE + 6.0); }
                tx.wake_after(Duration::from_millis((AFTER_CLOSE * 1000.0) as u64));
                return true;
            }
        }
        false
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Idle { idle: bool }

/// The button that starts a game's preview, or ends it and says how it's going.
/// Whether a game's card has the button.
pub(super) fn offered(e: &Event) -> bool { can_preview() && e.live && e.best().is_some() }

pub(super) fn button(s: &State, e: &Event) -> Option<El> {
    if !offered(e) { return None; }
    let pill = |name: &str, play: bool| row().key("preview").role("button").label(name.to_owned()).h(30.0).px(12.0).gap(7.0).radius(15.0).items_center().cursor(Cursor::Pointer).fill(black(0.55)).hover_fill(black(0.75)).press_fill(black(0.9)).border(1.0, white(0.22))
        .children(play.then(|| lit_ink(icon(&icons::PLAY, 11.0).color(Color::WHITE)))).child(lit_ink(label(name, 12.0, 600.0, Color::WHITE))).stop();
    let pill = |name: &str, play: bool| lit(pill(name, play), false);
    let Some(p) = s.live.previews(e) else {
        let id = e.id.clone();
        return Some(pill(t!("Preview"), true).on_act(move |s: &mut State, _: &mut Tx| s.start_preview(&id)));
    };
    #[cfg(engine)]
    let playing = p.video.as_ref().is_some_and(|v| !v.loading());
    #[cfg(not(engine))]
    let playing = false;
    Some(pill(p.note.unwrap_or(if playing { t!("Stop preview") } else { t!("Opening…") }), false).on_press(|s: &mut State, _: &mut Tx| s.live.preview = None))
}

/// The preview's picture, once there is one.
pub(super) fn screen(s: &State, e: &Event, w: f32, h: f32) -> Option<El> {
    #[cfg(engine)]
    if let Some(v) = s.live.previews(e).filter(|p| p.note.is_none()).and_then(|p| p.video.as_ref()).filter(|v| !v.loading()) {
        return Some(el().size(w, h).radius(10.0).clip_rounded(10.0).fill(Color::BLACK).native_surface(v.surface(), SurfaceFit::Fill));
    }
    let _ = (s, e, w, h);
    None
}

/// Both, laid over a game's picture.
pub(super) fn over(s: &State, e: &Event, picture: El, w: f32, h: f32) -> El {
    picture.children(screen(s, e, w, h).map(|x| el().pin(Some(0.0), Some(0.0), None, None).child(x)))
        .children(button(s, e).map(|b| el().pin(None, None, Some(10.0), Some(10.0)).child(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_is_where_the_picture_draws_in_the_page() {
        assert!(preview_platform(true, false));
        assert!(!preview_platform(true, true), "Android's picture plays behind the whole app");
        assert!(!preview_platform(false, false), "the browser has no engine to preview with");
    }

    #[test]
    fn a_preview_asks_about_every_playlist_and_after_every_stream() {
        let mut p = Preview::new("g", vec!["a|1".into(), "a|2".into(), "b|3".into()]);
        p.ask = Some(Ask { id: 1, key: "a|1".into() });
        assert_eq!(next(&mut p.rest, &mut p.free), Next::Ask("a|1".into()));
        assert!(p.reply(1, "a|1", true));
        assert_eq!(next(&mut p.rest, &mut p.free), Next::Open("a|1".into()));
        assert_eq!(next(&mut p.rest, &mut p.free), Next::Ask("a|2".into()), "a second copy on the same playlist is checked again");
        p.ask = Some(Ask { id: 2, key: "a|2".into() });
        assert!(p.reply(2, "a|2", false));
        assert!(p.in_use && p.free.is_empty());
        assert_eq!(next(&mut p.rest, &mut p.free), Next::Ask("b|3".into()), "busy skips the playlist");
        p.ask = Some(Ask { id: 3, key: "b|3".into() });
        assert!(p.reply(3, "b|3", true));
        assert_eq!(next(&mut p.rest, &mut p.free), Next::Open("b|3".into()));
        assert_eq!(next(&mut p.rest, &mut p.free), Next::GiveUp);
    }

    #[test]
    fn an_old_idle_reply_cannot_start_a_new_preview() {
        let key = "a|1";
        // Old idle reply (id 1, from a cancelled preview) arrives while the new preview (id 2) asks: ignored; the busy
        // reply then gives up.
        let mut new = Preview::new("g", vec![key.into()]);
        new.ask = Some(Ask { id: 2, key: key.into() });
        assert!(!new.reply(1, key, true));
        assert!(new.free.is_empty());
        assert!(new.reply(2, key, false));
        assert!(new.in_use && new.free.is_empty());
        assert_eq!(next(&mut new.rest, &mut new.free), Next::GiveUp);
        // New busy reply arrives first, then the old idle one: neither starts a stream.
        let mut new = Preview::new("g", vec![key.into()]);
        new.ask = Some(Ask { id: 3, key: key.into() });
        assert!(new.reply(3, key, false));
        assert!(!new.reply(1, key, true));
        assert!(new.in_use && new.free.is_empty());
        assert_eq!(next(&mut new.rest, &mut new.free), Next::GiveUp);
        // A reply for another key is not this one either.
        let mut other = Preview::new("g", vec![key.into(), "a|2".into()]);
        other.ask = Some(Ask { id: 4, key: key.into() });
        assert!(!other.reply(4, "a|2", true));
        assert!(other.reply(4, key, true));
        assert_eq!(next(&mut other.rest, &mut other.free), Next::Open(key.into()));
    }

    #[test]
    fn a_preview_stops_when_its_panel_closes_or_the_span_changes() {
        assert!(preview_visible(true, true, false, false, &View::Sport, Span::Week, Some("g"), true, true, "g"));
        assert!(!preview_visible(true, false, false, false, &View::Sport, Span::Week, Some("g"), true, true, "g"), "search or a title page covers the live page");
        assert!(!preview_visible(true, true, false, false, &View::Sport, Span::Month, Some("g"), true, true, "g"), "month hides the week panel");
        assert!(!preview_visible(true, true, false, false, &View::Sport, Span::Season, Some("g"), true, true, "g"));
        assert!(!preview_visible(true, true, false, false, &View::Sport, Span::Week, Some("other"), true, true, "g"));
        assert!(!preview_visible(true, true, false, false, &View::Sport, Span::Week, Some("g"), false, true, "g"), "the game left the feed");
        assert!(!preview_visible(true, true, false, false, &View::Sport, Span::Week, Some("g"), true, false, "g"), "no room for the panel");
        assert!(preview_visible(true, true, false, false, &View::Game("g".into()), Span::Month, None, true, false, "g"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_preview_ends_when_a_panel_or_sheet_covers_the_live_page() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), crate::ui::view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let mut rt = rune::Runtime::new(s, crate::ui::view, (960.0, 540.0), rune::Env::new(true, 1.0));
        let covers = if cfg!(linked) { 12 } else { 11 };
        for cover in 0..covers {
            rt.update(|s, _| {
                s.dest = crate::Dest::Live;
                s.live.view = View::Game("g".into());
                s.live.sport.events = vec![Event { id: "g".into(), ..Default::default() }];
                s.live.preview = Some(Preview::new("g", vec!["p|1".into()]));
                s.open.clear(); s.personal_collection = None; s.show_sign_in = false;
                s.downloads_open = false; s.syncing_open = false; s.account_open = false; s.menu = None;
                s.live.sheet = None; s.pin_entry = None; s.tv_context = None; s.asks.clear(); s.ask_note = None; s.taken = None;
                s.scanning_qr = false; s.keys.list = false; s.tv_keys = false; s.show_sources_open = false; s.show_season_download_open = false;
                #[cfg(linked)]
                { s.devices.open = false; }
                match cover {
                    0 => s.downloads_open = true,
                    1 => s.account_open = true,
                    2 => s.syncing_open = true,
                    3 => s.menu = Some("sort"),
                    4 => s.live.sheet = Some(super::streams::Sheet::on_now(Vec::new())),
                    5 => s.pin_entry = Some(crate::ui::PinEntry { step: crate::ui::PinStep::Unlock, digits: String::new(), wrong: false }),
                    6 => s.tv_context = Some(crate::TvContext { title: "T".into(), subtitle: String::new(), actions: Vec::new(), trigger: "g".into(), at: None }),
                    7 => s.asks.push(crate::Ask { code: "1".into(), name: "TV".into(), choices: Vec::new(), until: 0.0 }),
                    8 => s.taken = Some(crate::in_use::Taken::default()),
                    9 => s.scanning_qr = true,
                    10 => s.keys.list = true,
                    #[cfg(linked)]
                    11 => s.devices.open = true,
                    _ => {}
                }
            });
            assert!(!shown_in(&rt.state), "cover {cover} hides the live page");
            let mut stopped = false;
            rt.update(|s, tx| { stopped = s.poll_preview(tx); });
            assert!(stopped, "the covered preview stops: {cover}");
            assert!(rt.state.live.preview.is_none(), "and its connection is dropped: {cover}");
        }
    }

    #[cfg(not(engine))]
    #[test]
    fn a_preview_ends_when_search_or_a_title_covers_the_live_page() {
        use crate::ui::shortcuts::tests::runtime;
        for cover in 0..3 {
            let mut rt = runtime();
            rt.update(|s, _| {
                s.dest = crate::Dest::Live;
                s.live.view = View::Game("g".into());
                s.live.sport.events = vec![Event { id: "g".into(), ..Default::default() }];
                s.live.preview = Some(Preview::new("g", vec!["p|1".into()]));
            });
            assert!(shown_in(&rt.state), "the game's page is up: {cover}");
            rt.update(|s, tx| match cover {
                0 => s.begin_search(),
                1 => s.open_card(crate::Card { key: "c".into(), title: "C".into(), ..Default::default() }, tx),
                _ => s.open_personal_collection(crate::PersonalCollection::Watching, tx),
            });
            assert!(rt.state.live.preview.is_none(), "opening search or a title ends the preview: {cover}");
            assert!(!shown_in(&rt.state), "and it stays hidden while covered: {cover}");
            // Even a preview left behind cannot show through search or a title page.
            rt.update(|s, _| s.live.preview = Some(Preview::new("g", vec!["p|1".into()])));
            assert!(!shown_in(&rt.state), "a covered live page never shows a preview: {cover}");
        }
    }
}
