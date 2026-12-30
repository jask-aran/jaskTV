//! A live game's picture, playing muted in its card before it's opened. It's asked for by a press and lasts under a
//! minute: an account often has one connection, and whoever is watching on another device needs it. Only where the
//! player draws into the page (Windows); Android's plays behind the whole app.
use super::*;

/// How long one runs, in seconds.
const LASTS: f64 = 45.0;
/// Copies tried before saying none has a picture.
const TRIES: usize = 4;

pub(super) struct Preview {
    /// The game it's for, and its streams still to try after the one opening.
    event: String,
    rest: Vec<String>,
    /// The playlist found to have nothing else open, whether one is being asked about, and whether one was in use.
    free: String,
    asking: bool,
    in_use: bool,
    /// Whether a stream has been opened already.
    tried: bool,
    /// The stream being shown, as the player names it.
    #[cfg_attr(not(engine), allow(dead_code))]
    media_key: String,
    until: f64,
    /// Why there's nothing to see.
    note: Option<&'static str>,
    #[cfg(engine)]
    video: Option<Box<dyn crate::backend::Backend>>,
}

/// What a preview does next.
#[derive(Debug, PartialEq)]
enum Next { Ask(String), Open(String), GiveUp }

/// Each playlist is its own account, and one stream of it may be all it allows: it's asked about before the first of
/// its streams opens, not only the first playlist's.
fn next(rest: &mut Vec<String>, free: &str) -> Next {
    match rest.first() {
        None => Next::GiveUp,
        Some(k) if playlist(k) != free => Next::Ask(k.clone()),
        Some(_) => Next::Open(rest.remove(0)),
    }
}

fn playlist(key: &str) -> &str { key.split('|').next().unwrap_or("") }

/// Any engine that draws into the page can show a preview; Android's picture is behind the whole app.
fn preview_platform(engine: bool, android: bool) -> bool { engine && !android }

pub(super) fn can_preview() -> bool { preview_platform(cfg!(engine), cfg!(target_os = "android")) }

impl Guide {
    /// Ends the preview. Its player, when it's showing just what is about to play.
    #[cfg(engine)]
    pub(crate) fn take_preview(&mut self, media_key: &str) -> Option<Box<dyn crate::backend::Backend>> {
        let p = self.preview.take()?;
        p.video.filter(|v| p.media_key == media_key && v.failed().is_none())
    }

    fn previews(&self, e: &Event) -> Option<&Preview> { self.preview.as_ref().filter(|p| p.event == e.id) }
}

impl State {
    fn start_preview(&mut self, event: &str) {
        let Some(e) = self.live.event(event) else { return };
        let Some(mut keys) = e.best().map(|w| w.keys.iter().take(2).cloned().collect::<Vec<_>>()) else { return };
        keys.extend(sport::others(e, &keys).into_iter().map(|x| x.1));
        if keys.is_empty() { return; }
        self.live.preview = Some(Preview {
            event: event.to_string(), rest: keys.into_iter().take(TRIES).collect(), free: String::new(), asking: false, in_use: false, tried: false, media_key: String::new(), until: f64::MAX, note: None,
            #[cfg(engine)]
            video: None,
        });
        self.next_preview();
    }

    /// Whether a stream's playlist has nothing else open; then its streams are tried, or passed over.
    fn ask_preview(&mut self, key: String) {
        let Some(p) = &mut self.live.preview else { return };
        (p.asking, p.until) = (true, f64::MAX);
        let event = p.event.clone();
        net::get(&self.handle, &format!("/api/live/idle?k={}", crate::enc(&key)), move |s, r: Result<Idle, String>, tx| {
            // Closed, or another game's asked for, since.
            let Some(p) = s.live.preview.as_mut().filter(|p| p.asking && p.event == event) else { return };
            p.asking = false;
            if r.is_ok_and(|x| x.idle) { p.free = playlist(&key).to_string(); } else {
                p.in_use = true;
                p.rest.retain(|k| playlist(k) != playlist(&key));
            }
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
        let key = match next(&mut p.rest, &p.free) {
            Next::Ask(key) => return self.ask_preview(key),
            Next::Open(key) => key,
            Next::GiveUp => {
                (p.note, p.until) = (Some(if p.in_use { "Your stream is in use, or one has only just closed" } else { "No picture from this channel right now" }), clock + 6.0);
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
        let g = &self.live;
        let Some(p) = &g.preview else { return false };
        let shown = self.dest.is_live_page() && self.play.is_none() && self.handle.is_minimized() != Some(true)
            && match &g.view { View::Game(id) => *id == p.event, View::Sport => g.chosen.as_ref() == Some(&p.event), _ => false };
        if !shown || self.clock > p.until { self.live.preview = None; tx.animated(); return true; }
        tx.wake_after(Duration::from_millis(500));
        #[cfg(engine)]
        if let Some(v) = &p.video {
            // A clip the provider plays where nothing is on: remembered, for this game's streams and the next one's.
            let why = if v.loading() { "" } else if crate::stand_in_clip(v.duration()) { "clip" } else if v.black() { "black" } else { "" };
            let nothing = !why.is_empty();
            if nothing { if let Some(key) = p.media_key.strip_prefix("live|") { net::post("/api/live/seen", serde_json::json!({ "key": key, "ok": false, "why": why }).to_string()); } }
            if nothing || v.failed().is_some() || v.ended() || v.open_timed_out() { self.next_preview(); return true; }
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
    let pill = |name: &str, play: bool| row().key("preview").h(30.0).px(12.0).gap(7.0).radius(15.0).items_center().cursor(Cursor::Pointer).fill(black(0.55)).hover_fill(black(0.75)).press_fill(black(0.9)).border(1.0, white(0.22))
        .children(play.then(|| lit_ink(icon(&icons::PLAY, 11.0).color(Color::WHITE)))).child(lit_ink(label(name, 12.0, 600.0, Color::WHITE))).stop();
    let pill = |name: &str, play: bool| lit(pill(name, play), false);
    let Some(p) = s.live.previews(e) else {
        let id = e.id.clone();
        return Some(pill("Preview", true).on_act(move |s: &mut State, _: &mut Tx| s.start_preview(&id)));
    };
    #[cfg(engine)]
    let playing = p.video.as_ref().is_some_and(|v| !v.loading());
    #[cfg(not(engine))]
    let playing = false;
    Some(pill(p.note.unwrap_or(if playing { "Stop preview" } else { "Opening…" }), false).on_press(|s: &mut State, _: &mut Tx| s.live.preview = None))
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
    fn a_preview_asks_about_every_playlist_it_moves_on_to() {
        let mut rest: Vec<String> = ["a|1", "a|2", "b|3"].map(String::from).to_vec();
        assert_eq!(next(&mut rest, ""), Next::Ask("a|1".into()));
        assert_eq!(next(&mut rest, "a"), Next::Open("a|1".into()));
        assert_eq!(next(&mut rest, "a"), Next::Open("a|2".into()));
        assert_eq!(next(&mut rest, "a"), Next::Ask("b|3".into()), "another account, which may be in use");
        assert_eq!(rest.len(), 1);
        assert_eq!(next(&mut rest, "b"), Next::Open("b|3".into()));
        assert_eq!(next(&mut rest, "b"), Next::GiveUp);
    }
}
