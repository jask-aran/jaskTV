//! Playback outside the app's own screen: what plays, as the system's media controls show it (smtc.rs on Windows,
//! PlayerService.kt on a phone, TvVoice.kt for Alexa on a Fire TV), and what a film does when a phone leaves the app or is locked.

use crate::{Play, State};
use rune::Tx;

/// What plays, for controls outside the app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Now {
    pub title: String,
    pub detail: String,
    /// It plays, or will as soon as there is something to play.
    pub going: bool,
    pub live: bool,
    /// Another episode follows it.
    pub next: bool,
    /// It has a place to skip to: a film, or a live stream that can be gone back in.
    pub seeks: bool,
    /// Where it is and how long it is, in seconds. Of a live stream: within the part that can be gone back to.
    pub at: f64,
    pub length: f64,
    pub speed: f64,
}

impl Now {
    pub fn of(s: &State) -> Option<Now> { s.play.as_ref().map(|p| Now::playing(p, s.clock)) }

    fn playing(p: &Play, clock: f64) -> Now {
        let live = p.is_live();
        let span = p.live_span(clock);
        let (at, length) = match span {
            Some((from, edge)) => ((p.time() - from).max(0.0), edge - from),
            None if live => (0.0, 0.0),
            None => (p.time().max(0.0), p.duration.max(0.0)),
        };
        Now {
            title: p.item.title.clone(),
            detail: p.item.subtitle.clone().unwrap_or_default(),
            going: p.error.is_none() && p.waits.is_none() && p.in_use.holder.is_none() && p.going(),
            live, next: !live && !p.queue.is_empty(), seeks: length > 0.0, at, length,
            speed: p.speed_now(),
        }
    }
}

/// Settings, Playback, "When you leave the app", on a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leaving { Picture, Sound, Pause }

impl Leaving {
    pub const NAMES: [&'static str; 3] = ["Picture in picture", "Sound only", "Pause"];
    pub fn of(chosen: u8) -> Leaving { match chosen { 1 => Leaving::Sound, 2 => Leaving::Pause, _ => Leaving::Picture } }

    /// Whether going to another app has the film shrink to a little window. Only one that plays: a paused one would be in the way.
    pub fn shrinks(self, going: bool) -> bool { self == Leaving::Picture && going }
}

/// How the app went out of sight. Going into picture in picture isn't one of them: that is still in sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// The phone was locked, or another app came to the front with no little window left over it.
    Away,
    /// The little window was closed.
    Closed,
}

/// What a film does then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then { GoesOn, Pauses, Ends }

/// A little window that can't show (the phone is locked, or Android has them off for zedTV) pauses the film: whoever chose to
/// see it doesn't expect to only hear it.
pub fn then(chosen: Leaving, going: bool, tv: bool, how: Gone) -> Then {
    if tv { return Then::Pauses; }
    match (how, chosen) {
        (Gone::Closed, _) => Then::Ends,
        (Gone::Away, Leaving::Sound) if going => Then::GoesOn,
        _ => Then::Pauses,
    }
}

/// Applies one of the media controls' buttons: 0 play, 1 pause, 2 play/pause, then skip, next, stop and seek.
/// A pause made here is the person's, so an open room hears it as it does from the player's own button.
pub(crate) fn media_button(s: &mut State, tx: &mut Tx, button: i32, at: i64) {
    let t = Now::of(s).map_or(0.0, |n| n.at);
    match button {
        0..=2 => if s.play.is_some() {
            // One that waits for more of the film is paused by it too.
            let on = match button { 0 => true, 1 => false, _ => s.play.as_ref().is_some_and(|p| !p.going()) };
            if !on {
                #[cfg(engine)]
                {
                    // Report the pause asked for here: the engine's snapshot may still show it playing.
                    let at_ms = s.play.as_ref().map_or(0, |p| (p.time().max(0.0) * 1000.0) as i64);
                    if let Some(v) = s.play.as_ref().and_then(|p| p.video.as_ref()) { v.set_playing(false); }
                    crate::rooms::player_action(s, false, at_ms, tx);
                }
                // Without an engine toggle_player tells an open room itself, so only a pause that did not toggle reports here.
                #[cfg(not(engine))]
                if s.play.as_ref().is_some_and(|p| p.playing()) { s.toggle_player(); } else { crate::rooms::player_moved(s); }
            } else if !s.play.as_ref().is_some_and(|p| p.playing()) {
                #[cfg(engine)]
                {
                    // Report the play asked for here too: while Exo opens its snapshot can still show the film paused.
                    let at_ms = s.play.as_ref().map_or(0, |p| (p.time().max(0.0) * 1000.0) as i64);
                    if let Some(p) = &mut s.play { p.toggle(); }
                    crate::rooms::player_action(s, true, at_ms, tx);
                }
                #[cfg(not(engine))]
                s.toggle_player();
            }
        },
        3 => skip_to(s, t - 10.0),
        4 => skip_to(s, t + 10.0),
        5 => if s.play.as_ref().is_some_and(|p| !p.is_live() && !p.queue.is_empty()) { s.next(tx); },
        6 => s.stop(tx),
        7 => skip_to(s, at as f64 / 1000.0),
        _ => {}
    }
}

/// `to` as `Now::at` counts.
fn skip_to(s: &mut State, to: f64) {
    let from = s.play.as_ref().and_then(|p| p.live_span(s.clock)).map_or(0.0, |(from, _)| from);
    s.seek_to(from + to.max(0.0));
    #[cfg(target_os = "android")]
    phone::forget_line();
}

#[cfg(target_os = "android")]
pub use phone::*;
#[cfg(not(target_os = "android"))]
pub fn picture_allowed() -> bool { true }

#[cfg(target_os = "android")]
mod phone {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::{Acquire, Release}};
    use std::time::Instant;
    use rune::AppHandle;
    use super::*;

    /// What the app's stopping needs to know at once, from Android's main thread.
    static CHOSEN: AtomicU8 = AtomicU8::new(0);
    static GOING: AtomicBool = AtomicBool::new(false);
    static TV: AtomicBool = AtomicBool::new(false);
    /// Whether Android lets zedTV show a picture in picture (the person can turn that off).
    static PICTURE: AtomicBool = AtomicBool::new(true);
    static AWAY: AtomicBool = AtomicBool::new(false);
    static APP: Mutex<Option<AppHandle<State>>> = Mutex::new(None);
    static SAID: Mutex<Option<Said>> = Mutex::new(None);
    /// When the app last looked at what plays (`poll`), which is when its clock was set.
    static POLLED: Mutex<Option<Instant>> = Mutex::new(None);

    /// What the phone was last told, and when.
    struct Said { now: Now, line: String, at: Instant, art: Option<String> }

    pub fn picture_allowed() -> bool { PICTURE.load(Acquire) }

    /// Whether the app is out of sight while something plays on: no picture is drawn then.
    pub fn away() -> bool { AWAY.load(Acquire) }

    fn app() -> Option<AppHandle<State>> { APP.lock().unwrap_or_else(|e| e.into_inner()).clone() }

    /// From `poll`, before it moves the clock.
    pub fn polled(s: &State) {
        *POLLED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        sync(s);
    }

    /// Tells the phone's media controls what plays, when that isn't what they show already. On a TV it is Alexa who is told,
    /// and only what plays: there is no little window, and no picture to show.
    pub fn sync(s: &State) {
        let tv = crate::ui::on_tv() || crate::android::characteristics_tv();
        TV.store(tv, Release);
        CHOSEN.store(s.prefs.leaving, Release);
        *APP.lock().unwrap_or_else(|e| e.into_inner()) = Some(s.handle.clone());
        let now = Now::of(s);
        GOING.store(now.as_ref().is_some_and(|n| n.going), Release);
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        let Some(now) = now else {
            if said.take().is_some() { crate::android::now_playing(""); }
            return;
        };
        let shrinks = !tv && Leaving::of(s.prefs.leaving).shrinks(now.going);
        let aspect = s.play.as_ref().and_then(Play::picture_aspect).unwrap_or(16.0 / 9.0);
        let line = line(&now, shrinks, aspect);
        // They count on by themselves: only a place they wouldn't have come to is news.
        let moved = said.as_ref().is_none_or(|old| {
            let expected = old.now.at + if old.now.going { old.at.elapsed().as_secs_f64() * old.now.speed } else { 0.0 };
            (now.at - expected).abs() > if now.live { 15.0 } else { 2.0 } || (now.length - old.now.length).abs() > if now.live { 30.0 } else { 0.5 }
        });
        let art = if tv { None } else { crate::devices::playing_art(s) };
        let old_art = said.as_ref().map(|o| o.art.clone());
        if moved || said.as_ref().is_none_or(|old| old.line != line) {
            crate::android::now_playing(&format!("{line}\n{}\n{}", (now.at * 1000.0) as i64, (now.length * 1000.0) as i64));
            *said = Some(Said { now, line, at: Instant::now(), art: art.clone() });
        }
        if old_art.as_ref() != Some(&art) {
            if let Some(said) = said.as_mut() { said.art = art.clone(); }
            drop(said);
            if old_art.flatten().is_some() { crate::android::now_picture(&[]); }
            if let Some(art) = art { fetch(&s.handle, art); }
        }
    }

    fn fetch(handle: &AppHandle<State>, art: String) {
        crate::net::image_bytes(handle, crate::net::image(&art, "w342"), false, move |_, bytes| {
            let shown = SAID.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.art.as_ref() == Some(&art));
            if let Some(bytes) = bytes.filter(|_| shown) { crate::android::now_picture(&bytes); }
        });
    }

    /// A button of the media controls, by PlayerService's number for it. `at` in ms, for the seek bar.
    pub fn press(button: i32, at: i64) {
        let Some(app) = app() else { return };
        app.update(move |s, tx| {
            super::media_button(s, tx, button, at);
            sync(s);
        });
    }

    /// What plays was just moved by a media button here.
    pub(super) fn forget_line() {
        if let Some(said) = SAID.lock().unwrap_or_else(|e| e.into_inner()).as_mut() { said.line.clear(); }
    }

    /// The app went out of sight. True when what plays goes on.
    pub fn gone(closed: bool) -> bool {
        let (how, tv) = (if closed { Gone::Closed } else { Gone::Away }, TV.load(Acquire));
        // Paused, it still notes its place and shows in the controls that it is.
        if !tv { AWAY.store(true, Release); }
        let then = then(Leaving::of(CHOSEN.load(Acquire)), GOING.load(Acquire), tv, how);
        if then != Then::GoesOn { crate::exo::pause_now(); }
        // `stop` keeps the place and lets go of the stream.
        if then == Then::Ends { press(6, 0); }
        then == Then::GoesOn
    }

    /// The app is in sight again; whether Android would let it show a picture in picture.
    pub fn back(picture: bool) {
        PICTURE.store(picture, Release);
        AWAY.store(false, Release);
        // Its session ended when the app was left, so it is told again from the start.
        if TV.load(Acquire) { *SAID.lock().unwrap_or_else(|e| e.into_inner()) = None; }
    }

    /// Rune asks the app for nothing while it isn't drawn. This does what it would have: the place is noted, the other devices
    /// hear what plays, the next episode starts, a lost connection is mended.
    pub fn tick() {
        let Some(app) = app().filter(|_| away()) else { return };
        app.update_if(|s, tx| {
            // On from where the last look left the clock.
            let since = POLLED.lock().unwrap_or_else(|e| e.into_inner()).map_or(0.0, |at| at.elapsed().as_secs_f64());
            let now = s.clock + since;
            crate::poll(s, now, tx)
        });
    }

    fn line(n: &Now, shrinks: bool, aspect: f32) -> String {
        let one = |t: &str| t.replace(['\n', '\r'], " ");
        let flags = [n.going, n.live, n.next, n.seeks, shrinks].map(|f| if f { '1' } else { '0' }).iter().collect::<String>();
        format!("{}\n{}\n{flags}\n{}\n{}", one(&n.title), one(&n.detail), (aspect * 1000.0) as i32, (n.speed * 1000.0) as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_in_picture_shrinks_a_film_that_plays_and_pauses_where_it_cant_show() {
        let c = Leaving::of(0);
        assert_eq!(c, Leaving::Picture);
        assert!(c.shrinks(true));
        assert!(!c.shrinks(false));
        // Locked, or Android's own switch for it is off.
        assert_eq!(then(c, true, false, Gone::Away), Then::Pauses);
    }

    #[test]
    fn sound_only_goes_on_when_the_app_is_left_or_the_phone_locked() {
        let c = Leaving::of(1);
        assert!(!c.shrinks(true));
        assert_eq!(then(c, true, false, Gone::Away), Then::GoesOn);
        // One that was paused, or waits for the provider, doesn't start talking in a pocket.
        assert_eq!(then(c, false, false, Gone::Away), Then::Pauses);
    }

    #[test]
    fn pause_pauses_however_the_app_is_left() {
        let c = Leaving::of(2);
        assert!(!c.shrinks(true));
        assert_eq!(then(c, true, false, Gone::Away), Then::Pauses);
    }

    #[test]
    fn closing_the_little_window_ends_the_film_whatever_was_chosen() {
        for chosen in 0..3 { for going in [true, false] { assert_eq!(then(Leaving::of(chosen), going, false, Gone::Closed), Then::Ends); } }
    }

    #[test]
    fn a_tv_pauses_as_it_always_did() {
        for chosen in 0..3 { for how in [Gone::Away, Gone::Closed] { assert_eq!(then(Leaving::of(chosen), true, true, how), Then::Pauses); } }
    }

    #[test]
    fn a_phone_asks_what_to_do_and_a_computer_and_a_tv_dont() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (400.0, 900.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.dest = crate::Dest::Settings;
        s.settings_page = (0..9).filter_map(crate::ui::settings::Page::nth).find(|p| matches!(p, crate::ui::settings::Page::Playback));
        let size = if crate::ui::phone_layout() { (400.0, 2400.0) } else { (1280.0, 2400.0) };
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("seg-source-height").is_some(), "the page is up");
        assert_eq!(rt.presented("seg-leaving").is_some(), crate::ui::phone_layout() && !crate::ui::on_tv());
        if let Some(sound) = rt.presented("seg-leaving-1").map(|p| p.0) {
            rt.pointer_down(sound[0] + 10.0, sound[1] + 10.0);
            rt.frame(1.0 / 60.0);
            rt.pointer_up(sound[0] + 10.0, sound[1] + 10.0);
            rt.frame(1.0 / 60.0);
            assert_eq!(Leaving::of(rt.state.prefs.leaving), Leaving::Sound);
        }
    }

    #[test]
    fn the_choice_is_kept_and_an_unknown_one_is_the_usual() {
        let mut p: crate::prefs::Prefs = serde_json::from_str(r#"{"leaving":9}"#).unwrap();
        p.normalize();
        assert_eq!(p.leaving, 0);
        assert_eq!(serde_json::from_str::<crate::prefs::Prefs>("{}").unwrap().leaving, 0);
        assert!(serde_json::to_string(&crate::prefs::Prefs { leaving: 1, ..Default::default() }).unwrap().contains(r#""leaving":1"#));
    }
}
