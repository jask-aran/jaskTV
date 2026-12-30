//! What a phone says to the hand. Nine words, each with one meaning, and the same act says the same word on every page.
//! What each feels like is in one place too: android/src/Haptics.kt.
//!
//! Only a finger on a phone is answered: not a TV, not a computer, not a key press. Scrolling, opening a page and whatever
//! happens by itself say nothing. A gesture says one word at most, so what knows more speaks first: a page's own handler
//! runs before the control it's on says its word, which is then left out.
use rune::time::Instant;
use rune::{Drag, El, IntoPressHandler, Phase, Tx};
use std::cell::RefCell;
use std::time::Duration;

/// Kotlin knows them by number (`Haptics.kt`): the order is theirs too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub(crate) enum Feel {
    /// Another choice, or a step along a bar.
    Tick,
    /// A key of the remote or the PIN pad went down.
    Key,
    /// A main action: play, pause, add, send, a jump in the film. The remote's OK.
    Press,
    On,
    Off,
    /// A long press opened its menu, or picked something up.
    Hold,
    /// The end of a bar.
    Edge,
    /// What the finger was waiting for worked.
    Done,
    /// It didn't.
    Refused,
}

/// The setting (`Prefs::haptics`), as Settings lists it. Light has no ticks, and the rest is softer.
pub(crate) const LEVELS: [&str; 3] = ["Off", "Light", "Full"];
pub(crate) const FULL: u8 = 2;

/// Ticks closer than this run into a buzz.
const APART: Duration = Duration::from_millis(45);
/// Two words closer than this are the same gesture's.
const GESTURE: Duration = Duration::from_millis(60);
/// How long after a key what happens is that key's doing.
const KEYED: Duration = Duration::from_millis(300);
/// How long someone waits for what they pressed.
const WAITS: Duration = Duration::from_secs(20);
/// How far apart a bar's ticks are, under the finger.
const STEP: f32 = 18.0;

struct Voice { level: u8, last: Option<(Feel, Instant)>, keyed: Option<Instant>, asked: Option<Instant>, #[cfg(test)] said: Vec<Feel> }

// All of it is on the thread the pages are drawn and pressed on, which on Android is the main one.
thread_local! {
    static VOICE: RefCell<Voice> = const { RefCell::new(Voice { level: FULL, last: None, keyed: None, asked: None, #[cfg(test)] said: Vec::new() }) };
}

impl Voice {
    fn lets(&self, word: Feel, now: Instant) -> bool {
        let since = |at: Instant| now.saturating_duration_since(at);
        if self.level == 0 || self.level < FULL && word == Feel::Tick || self.keyed.is_some_and(|at| since(at) < KEYED) { return false; }
        let outcome = |w: Feel| matches!(w, Feel::Done | Feel::Refused);
        match self.last {
            None => true,
            Some((_, at)) if word == Feel::Tick => since(at) >= APART,
            // A tick on the way there, or the key that brought the answer, doesn't take its place.
            Some((last, at)) => last == Feel::Tick || outcome(word) && !outcome(last) || since(at) >= GESTURE,
        }
    }
}

pub(crate) fn say(word: Feel) {
    if !crate::notices::phone() { return; }
    VOICE.with_borrow_mut(|v| {
        let now = Instant::now();
        if matches!(word, Feel::Press | Feel::Key) { v.asked = Some(now); }
        if !v.lets(word, now) { return; }
        v.last = Some((word, now));
        #[cfg(test)]
        v.said.push(word);
        #[cfg(target_os = "android")]
        crate::android::haptic(word as i32, v.level < FULL);
    });
}

/// On or off, whichever it is now.
pub(crate) fn switched(on: bool) { say(if on { Feel::On } else { Feel::Off }); }

/// Core's answer to something pressed. One that worked shows by itself.
pub(crate) fn answered(r: &Result<serde_json::Value, String>) { if !matches!(r, Ok(v) if v["ok"] == true) { say(Feel::Refused); } }

/// Whether something was pressed a moment ago that may still be waited for.
pub(crate) fn waited() -> bool { VOICE.with_borrow(|v| v.asked.is_some_and(|at| at.elapsed() < WAITS)) }

/// The setting, as each page is drawn and as it changes.
pub(crate) fn set(level: u8) { VOICE.with_borrow_mut(|v| v.level = level); }

/// A key was pressed or let go: what it does isn't a finger's.
pub(crate) fn keyed() { VOICE.with_borrow_mut(|v| v.keyed = Some(Instant::now())); }

/// A finger along a bar, `at` of the way (past either end counts as the end): ticks as it passes each of `steps` and each of
/// `marks`, and the ends. The gesture's own scratch number keeps where it was.
pub(crate) fn slid(d: &mut Drag, at: f32, steps: f32, marks: &[f32]) {
    if !d.touch { return; }
    const END: f32 = 1e6;
    let place = if at <= 0.0 { -1.0 } else if at >= 1.0 { END } else { (at * steps).floor() + marks.iter().filter(|m| **m <= at).count() as f32 };
    let was = std::mem::replace(&mut d.data, place);
    if d.phase == Phase::Move && was != place { say(if place < 0.0 || place == END { Feel::Edge } else { Feel::Tick }); }
}

/// [`slid`] for a seek bar, with its ticks as far apart as a finger can tell. `from`: where it begins, of its width.
pub(crate) fn sought(d: &mut Drag, from: f32, marks: &[f32]) {
    if d.w <= 0.0 || from >= 1.0 { return; }
    let (at, steps) = ((d.x / d.w - from) / (1.0 - from), (d.w * (1.0 - from) / STEP).round().max(1.0));
    slid(d, at, steps, marks);
}

/// `on_press` with its word, said after the handler.
pub(crate) trait Feels: Sized {
    fn feels(self, word: Feel) -> Self;
    /// Says it as the finger goes down, as a key does.
    fn feels_down(self, word: Feel) -> Self;
    /// One of several choices.
    fn on_choose<M>(self, press: impl IntoPressHandler<M>) -> Self;
    /// A main action.
    fn on_act<M>(self, press: impl IntoPressHandler<M>) -> Self;
    /// A switch, which is `on` now.
    fn on_switch<M>(self, on: bool, press: impl IntoPressHandler<M>) -> Self;
}

impl Feels for El {
    fn feels(self, word: Feel) -> El {
        if !crate::notices::phone() { return self; }
        self.chain_on_press(move |_: &mut crate::State, tx: &mut Tx| { say(word); tx.live_only(); })
    }
    fn feels_down(self, word: Feel) -> El {
        if !crate::notices::phone() { return self; }
        self.on_pressing_change(move |_: &mut crate::State, down: bool, tx: &mut Tx| { if down { say(word); } tx.live_only(); })
    }
    fn on_choose<M>(self, press: impl IntoPressHandler<M>) -> El { self.on_press(press).feels(Feel::Tick) }
    fn on_act<M>(self, press: impl IntoPressHandler<M>) -> El { self.on_press(press).feels(Feel::Press) }
    fn on_switch<M>(self, on: bool, press: impl IntoPressHandler<M>) -> El { self.on_press(press).feels(if on { Feel::Off } else { Feel::On }) }
}

/// What was said since it was last asked, and the next gesture is a new one.
#[cfg(test)]
pub(crate) fn said() -> Vec<Feel> { VOICE.with_borrow_mut(|v| { (v.last, v.keyed) = (None, None); std::mem::take(&mut v.said) }) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_word_a_gesture_and_no_buzz() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let after = |last: Feel, word: Feel, ms: u64| Voice { level: FULL, last: Some((last, start)), keyed: None, asked: None, said: vec![] }.lets(word, at(ms));
        assert!(!after(Feel::On, Feel::Tick, 0) && !after(Feel::On, Feel::Press, 0), "the page's own word was first");
        assert!(!after(Feel::Tick, Feel::Tick, 30) && after(Feel::Tick, Feel::Tick, 50));
        assert!(after(Feel::Tick, Feel::Edge, 0), "the end is always felt");
        assert!(after(Feel::Key, Feel::Refused, 10) && !after(Feel::Refused, Feel::Press, 0) && !after(Feel::Refused, Feel::Done, 10));
        assert!(after(Feel::Key, Feel::Key, 80), "two thumbs");
        let v = |level, keyed| Voice { level, last: None, keyed, asked: None, said: vec![] };
        for word in [Feel::Tick, Feel::Key, Feel::Press, Feel::On, Feel::Off, Feel::Hold, Feel::Edge, Feel::Done, Feel::Refused] {
            assert!(!v(0, None).lets(word, start) && v(FULL, None).lets(word, start));
            assert_eq!(v(1, None).lets(word, start), word != Feel::Tick, "Light has no ticks");
            assert!(!v(FULL, Some(start)).lets(word, at(100)) && v(FULL, Some(start)).lets(word, at(400)), "a key's doing");
        }
    }
}
