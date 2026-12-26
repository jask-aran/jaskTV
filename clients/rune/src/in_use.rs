//! The playlist's stream is with another of the account's devices: the player says whose and what they watch, and can have
//! it stopped there. Core knows who has it (rust/core/src/logins.rs), with a home server or without one.
//!
//! The question goes out as the stream is opened, not before it, so a play nobody is in the way of waits for nothing. The
//! opening itself carries `ask=1`: core then refuses it rather than cut the other device off.
use super::*;

/// The device in the way, as core tells it.
#[derive(serde::Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Holder {
    pub device: String,
    pub name: String,
    pub title: String,
    pub detail: String,
    pub paused: bool,
    pub can_stop: bool,
}

impl Holder {
    /// "Living room TV is watching Dune".
    pub fn words(&self) -> String {
        let name = if self.name.is_empty() { "Another device" } else { &self.name };
        let what = [self.title.as_str(), self.detail.as_str()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
        match (what.is_empty(), self.paused) {
            (true, false) => format!("{name} is using your playlist’s stream"),
            (true, true) => format!("{name} has your playlist’s stream, paused"),
            (false, false) => format!("{name} is watching {what}"),
            (false, true) => format!("{name} has {what} paused"),
        }
    }
}

#[derive(Default)]
pub struct InUse {
    pub holder: Option<Holder>,
    /// Being stopped there.
    pub stopping: bool,
    /// Why that didn't work.
    pub failed: Option<String>,
    /// The question is out: a failure to open waits for its answer.
    asking: bool,
    /// The other device has been told to stop, so this one doesn't ask again.
    take: bool,
    /// Opening it was refused, and the question still has to go out.
    refused: bool,
    ask: bool,
    again_at: f64,
}

/// How often a device that waits looks whether the other is done.
const AGAIN: f64 = 5.0;

#[derive(serde::Deserialize)]
struct Asked { #[serde(default)] holder: Option<Holder> }

/// Where the player opens what it plays: refused while another device has the stream, unless that one was stopped.
pub fn address(key: &str, take: bool) -> String { net::url(&format!("/api/direct?k={}{}", enc(key), if take { "" } else { "&ask=1" })) }

impl Play {
    pub fn address(&self) -> String { address(&self.item.media_key, self.in_use.take) }
    /// A failure isn't one yet: it may be that another device has the stream.
    pub fn asking(&self) -> bool { self.in_use.asking }
}

impl InUse {
    /// Whether `why` is core's refusal (409) of a stream another device took since: who it is gets asked first. Once: when
    /// nobody has it after all, it's opened without asking.
    pub fn refused(&mut self, why: &str) -> bool {
        // FFmpeg only says "4XX Client Error, but not one of 40{0,1,3,4}".
        if self.take || self.refused || !(why.contains("409") || why.contains("4XX")) { return false; }
        (self.refused, self.ask, self.asking) = (true, true, true);
        true
    }

    /// For another try at opening it.
    pub fn again(&mut self) { *self = InUse { take: self.take, refused: self.refused, ..Default::default() }; }
}

impl State {
    /// Asks core who is in the way of what has just been opened.
    pub fn ask_who_plays(&mut self) {
        let Some(p) = &mut self.play else { return };
        if p.in_use.take { return; }
        p.in_use.asking = true;
        let key = p.item.media_key.clone();
        net::get(&self.handle, &format!("/api/logins/ask?k={}", enc(&key)), move |s, r: Result<Asked, String>, tx| {
            let now = s.clock;
            let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key && p.in_use.asking) else { return };
            p.in_use.asking = false;
            // An older server doesn't know the question; one that can't answer holds up nothing.
            let holder = r.ok().and_then(|r| r.holder);
            match holder {
                Some(h) if !p.opened => {
                    let first = p.in_use.holder.is_none();
                    p.error = Some(h.words());
                    p.retry_at = 0.0;
                    p.in_use.again_at = now + AGAIN;
                    p.in_use.holder = Some(h);
                    #[cfg(engine)]
                    { flush_tap(p); reset_tap(p); p.video = None; }
                    if first { tx.focus_when_shown("retry-playback", true); }
                }
                // It has stopped there by itself.
                None if p.in_use.holder.is_some() && !p.in_use.stopping => s.retry_playback(),
                None if p.in_use.refused => { p.in_use.take = true; s.retry_playback(); }
                _ => {}
            }
            tx.wake_after(std::time::Duration::from_millis(16));
        });
    }

    /// While the other device plays, this one starts as soon as that stops.
    pub fn poll_in_use(&mut self, now: f64) {
        let Some(p) = &self.play else { return };
        let u = &p.in_use;
        let again = u.holder.is_some() && !u.stopping && !u.asking && now >= u.again_at;
        if !again && !u.ask { return; }
        if let Some(p) = &mut self.play { p.in_use.ask = false; }
        self.ask_who_plays();
    }

    /// Has the other device let go of the stream, then plays here.
    pub fn stop_it_there(&mut self) {
        let Some(p) = &mut self.play else { return };
        let Some(h) = p.in_use.holder.clone().filter(|_| !p.in_use.stopping) else { return };
        (p.in_use.stopping, p.in_use.failed) = (true, None);
        let key = p.item.media_key.clone();
        let body = serde_json::json!({ "k": key, "device": h.device }).to_string();
        net::post_then(&self.handle, "/api/logins/stop", body, move |s, r, tx| {
            let now = s.clock;
            let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key && p.in_use.stopping) else { return };
            if r.as_ref().is_ok_and(|v| v["ok"] == true) {
                p.in_use.take = true;
                s.retry_playback();
            } else {
                let why = r.ok().and_then(|v| v["error"].as_str().map(str::to_string));
                p.in_use.stopping = false;
                p.in_use.failed = Some(why.unwrap_or_else(|| format!("{} couldn’t be stopped from here.", h.name)));
                p.in_use.again_at = now + AGAIN;
            }
            tx.wake_after(std::time::Duration::from_millis(16));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_in_the_way_is_named_with_what_it_plays() {
        let h: Asked = serde_json::from_str(r#"{"holder":{"device":"d","name":"Living room TV","title":"Dune","detail":"2021","kind":"play","paused":false,"pausedFor":null,"canStop":true,"seconds":40,"heard":2,"blocks":true,"far":false}}"#).unwrap();
        let h = h.holder.unwrap();
        assert!(h.can_stop && h.words() == "Living room TV is watching Dune, 2021", "{}", h.words());
        assert_eq!(Holder { paused: true, detail: String::new(), ..h.clone() }.words(), "Living room TV has Dune paused");
        assert_eq!(Holder { title: String::new(), detail: String::new(), ..h }.words(), "Living room TV is using your playlist’s stream");
        assert!(serde_json::from_str::<Asked>(r#"{"holder":null}"#).unwrap().holder.is_none());
        let mut u = InUse::default();
        assert!(!u.refused("5XX: 503") && u.refused("Playback failed (HTTP 409)") && !u.refused("409"), "asked about once");
        assert!(address("live|a|1", false).ends_with("/api/direct?k=live%7Ca%7C1&ask=1") && !address("live|a|1", true).contains("ask"));
    }

    #[test]
    fn the_player_says_who_has_the_stream_and_ok_stops_it_there() {
        let app = App::new(AppSpec::without_init("t", (960.0, 540.0), crate::ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.play(Playing { title: "Dune".into(), media_key: "movie|a|1".into(), ..Default::default() }, vec![]);
        let h = Holder { device: "d".into(), name: "Living room TV".into(), title: "A very long programme name that has to take two lines on a small window".into(), can_stop: true, ..Default::default() };
        let p = s.play.as_mut().unwrap();
        (p.error, p.in_use.holder) = (Some(h.words()), Some(h));
        let mut rt = rune::Runtime::new(s, crate::ui::view, (960.0, 540.0), rune::Env::new(true, 1.0));
        rt.update(|_, tx| tx.focus_when_shown("retry-playback", true));
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        let r = rt.presented("retry-playback").expect("the button is shown").0;
        assert!(r[0] > 200.0 && r[0] + r[2] < 760.0 && r[1] > 200.0 && r[1] + r[3] < 480.0, "in the middle: {r:?}");
        assert_eq!(rt.core().focused_key().as_deref(), Some("retry-playback"));
        rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.play.as_ref().unwrap().in_use.stopping, "OK stops it there");
    }
}
