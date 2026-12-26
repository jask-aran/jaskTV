//! A live game's picture, playing muted in its card before it's opened. It's asked for by a press and lasts under a
//! minute: an account often has one connection, and whoever is watching on another device needs it. Only where the
//! player draws into the page (Windows); Android's plays behind the whole app.
use super::*;

/// How long one runs, in seconds.
const LASTS: f64 = 45.0;
/// Copies tried before saying none has a picture.
const TRIES: usize = 3;

pub(super) struct Preview {
    /// The game it's for, and its streams still to try after the one opening.
    event: String,
    rest: Vec<String>,
    /// The stream being shown, as the player names it.
    #[cfg_attr(not(engine), allow(dead_code))]
    media_key: String,
    until: f64,
    /// Why there's nothing to see.
    note: Option<&'static str>,
    #[cfg(engine)]
    video: Option<Box<dyn crate::backend::Backend>>,
}

pub(super) fn can_preview() -> bool { cfg!(windows) }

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
        let Some(keys) = self.live.event(event).and_then(|e| e.best()).map(|w| w.keys.clone()) else { return };
        let Some(first) = keys.first().cloned() else { return };
        self.live.preview = Some(Preview {
            event: event.to_string(), rest: keys.into_iter().take(TRIES).collect(), media_key: String::new(), until: f64::MAX, note: None,
            #[cfg(engine)]
            video: None,
        });
        let event = event.to_string();
        net::get(&self.handle, &format!("/api/live/idle?k={}", crate::enc(&first)), move |s, r: Result<Idle, String>, tx| {
            let clock = s.clock;
            // Closed, or another game's asked for, since.
            let Some(p) = s.live.preview.as_mut().filter(|p| p.event == event) else { return };
            if r.is_ok_and(|x| x.idle) { s.next_preview(); } else { (p.note, p.until) = (Some("Something else is using your streams"), clock + 6.0); }
            tx.wake_after(Duration::from_millis(250));
            tx.instant();
        });
    }

    /// Opens the next of the preview's streams, or says none had a picture.
    fn next_preview(&mut self) {
        let clock = self.clock;
        let Some(p) = &mut self.live.preview else { return };
        #[cfg(engine)]
        { p.video = None; }
        if p.rest.is_empty() { (p.note, p.until) = (Some("No picture from this channel right now"), clock + 6.0); return; }
        p.media_key = format!("live|{}", p.rest.remove(0));
        p.until = clock + LASTS;
        #[cfg(engine)]
        {
            let mut prefs = self.prefs.clone();
            prefs.volume = 0.0;
            // A little after a copy that wouldn't open, whose connection has to close first.
            let video = crate::backend::open(net::url(&format!("/api/direct?k={}", crate::enc(&p.media_key))), 0.0, self.waker.clone(), prefs, Duration::from_millis(if p.rest.len() + 1 < TRIES { 700 } else { 0 }));
            video.set_volume(0.0);
            p.video = Some(video);
        }
    }

    /// Ends the preview when its time is up or its card is gone, and moves on from a stream that won't open.
    pub(crate) fn poll_preview(&mut self, tx: &mut Tx) -> bool {
        let g = &self.live;
        let Some(p) = &g.preview else { return false };
        let shown = self.dest.is_live_page() && self.play.is_none() && self.handle.is_minimized() != Some(true)
            && match &g.view { View::Game(id) => *id == p.event, View::Sport => g.span == Span::Day || g.chosen.as_ref() == Some(&p.event), _ => false };
        if !shown || self.clock > p.until { self.live.preview = None; tx.animated(); return true; }
        tx.wake_after(Duration::from_millis(500));
        #[cfg(engine)]
        if p.video.as_ref().is_some_and(|v| v.failed().is_some() || v.ended() || v.open_timed_out()) { self.next_preview(); return true; }
        false
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Idle { idle: bool }

/// The button that starts a game's preview, or ends it and says how it's going.
pub(super) fn button(s: &State, e: &Event) -> Option<El> {
    if !can_preview() || !e.live || e.best().is_none() { return None; }
    let pill = |name: &str, play: bool| row().key("preview").h(30.0).px(12.0).gap(7.0).radius(15.0).items_center().cursor(Cursor::Pointer).fill(black(0.55)).hover_fill(black(0.75)).press_fill(black(0.9)).border(1.0, white(0.22))
        .children(play.then(|| icon(&icons::PLAY, 11.0).color(Color::WHITE))).child(label(name, 12.0, 600.0, Color::WHITE)).stop();
    let Some(p) = s.live.previews(e) else {
        let id = e.id.clone();
        return Some(pill("Preview", true).on_press(move |s: &mut State, _: &mut Tx| s.start_preview(&id)));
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
