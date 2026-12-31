//! The playlist's stream is with another of the account's devices: the player says whose and what they watch, and can have
//! it stopped there. Core knows who has it (rust/core/src/logins.rs), with a home server or without one.
//!
//! The question goes out as the stream is opened, not before it, so a play nobody is in the way of waits for nothing. The
//! opening itself carries `ask=1`: core then refuses it rather than cut the other device off.
use super::*;

/// What another device has on, as a row and the player's card show it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct On {
    pub title: String,
    pub paused: bool,
    /// The profile's name and colour. No name: the first profile, before it was given one, or an older app, which doesn't say.
    pub name: Option<String>,
    pub colour: usize,
    /// It is the profile this device is on.
    pub mine: bool,
    pub art: Option<String>,
    /// How far through it is.
    pub done: Option<f32>,
}

impl On {
    /// `v`: a device's presence, or what core says of whoever has the stream.
    pub fn of(v: &serde_json::Value) -> Option<On> {
        let title = v["title"].as_str().filter(|t| !t.is_empty())?.to_string();
        let now = || net::wall_ms() as i64;
        let (paused, dur) = (v["playing"] == false || v["paused"] == true, v["durationMs"].as_i64().unwrap_or(0));
        let since = if paused { 0 } else { now().saturating_sub(v["at"].as_i64().unwrap_or_else(now)).clamp(0, 180_000) };
        let at = v["positionMs"].as_i64().unwrap_or(0) + since;
        Some(On {
            title, paused,
            name: v["who"]["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string),
            colour: v["who"]["colour"].as_i64().unwrap_or(0).max(0) as usize,
            mine: v["mine"] == true,
            art: v["art"].as_str().filter(|a| a.starts_with('/')).map(str::to_string),
            done: (dur > 0).then(|| (at as f32 / dur as f32).clamp(0.0, 1.0)),
        })
    }

    /// "Sam, on Living room TV".
    pub fn line(&self, device: &str) -> String {
        match (self.mine, &self.name, self.paused) {
            (true, _, false) => crate::tf!("inuse.lineYouOn", "device" => device),
            (true, _, true) => crate::tf!("inuse.lineYouPaused", "device" => device),
            (false, Some(n), false) => crate::tf!("inuse.lineOtherOn", "name" => n, "device" => device),
            (false, Some(n), true) => crate::tf!("inuse.lineOtherPaused", "name" => n, "device" => device),
            (false, None, true) => crate::tf!("inuse.linePaused", "device" => device),
            (false, None, false) => crate::tf!("inuse.lineOn", "device" => device),
        }
    }

    /// Whoever it is, where a sentence starts with them.
    pub fn somebody(&self) -> String { self.name.clone().unwrap_or_else(|| crate::t!("Someone").to_string()) }
}

/// The device in the way, as core tells it.
#[derive(serde::Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Holder {
    pub device: String,
    pub name: String,
    /// What it plays, by which it is told to stop: seldom what is wanted here. Empty from an older server.
    pub key: String,
    pub title: String,
    pub detail: String,
    pub paused: bool,
    pub can_stop: bool,
    /// Whose profile it plays for: {id, name, colour}. Null from an older app.
    pub who: serde_json::Value,
    /// That is the profile this device is on.
    pub mine: bool,
    pub art: Option<String>,
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl Holder {
    /// The key to stop it by, for `wanted` to play.
    pub fn plays<'a>(&'a self, wanted: &'a str) -> &'a str { if self.key.is_empty() { wanted } else { &self.key } }

    fn device(&self) -> String { if self.name.is_empty() { crate::t!("another device").to_string() } else { self.name.clone() } }

    /// The profile's name, when it has one.
    pub fn person(&self) -> Option<&str> { self.who["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) }

    pub fn on(&self) -> On {
        On { title: self.title.clone(), paused: self.paused, name: self.person().map(str::to_string), colour: self.who["colour"].as_i64().unwrap_or(0).max(0) as usize,
            mine: self.mine, art: self.art.clone().filter(|a| a.starts_with('/')), done: None }
    }

    /// "Sam is watching Dune".
    pub fn words(&self) -> String {
        if self.mine {
            return match (self.title.is_empty(), self.paused) {
                (true, false) => crate::t!("inuse.youUsing").to_string(),
                (true, true) => crate::t!("inuse.youStreamPaused").to_string(),
                (false, false) => crate::tf!("inuse.youWatching", "title" => &self.title),
                (false, true) => crate::tf!("inuse.youTitlePaused", "title" => &self.title),
            };
        }
        let who = self.person().map(str::to_string).unwrap_or_else(|| capitalised(&self.device()));
        match (self.title.is_empty(), self.paused) {
            (true, false) => crate::tf!("inuse.whoUsing", "who" => &who),
            (true, true) => crate::tf!("inuse.whoStreamPaused", "who" => &who),
            (false, false) => crate::tf!("inuse.whoWatching", "who" => &who, "title" => &self.title),
            (false, true) => crate::tf!("inuse.whoTitlePaused", "who" => &who, "title" => &self.title),
        }
    }

    /// Where, when the words above don't say.
    pub fn place(&self) -> String {
        let on = (self.mine || self.person().is_some()).then(|| crate::tf!("inuse.placeOn", "device" => self.device()));
        [on, Some(self.detail.clone()).filter(|d| !d.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(", ")
    }

    /// The button the card starts on: another person's film isn't stopped by a press of OK.
    pub fn first(&self) -> &'static str { if self.mine && self.can_stop { "in-use-take" } else { "in-use-leave" } }
}

/// This device was playing, and another took the stream: who, and where they are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taken {
    pub title: String,
    pub device: String,
    pub person: Option<String>,
    pub colour: usize,
    /// By the profile that watched here: it went on somewhere else, and needs no more than a word.
    pub mine: bool,
    pub since: f64,
}

/// How long that word stays.
pub const TAKEN_FOR: f64 = 7.0;

impl Taken {
    pub fn new(by: &serde_json::Value, me: Option<&str>, since: f64) -> Taken {
        let text = |v: &serde_json::Value| v.as_str().map(str::trim).filter(|x| !x.is_empty()).map(str::to_string);
        Taken {
            title: String::new(), device: text(&by["name"]).unwrap_or_else(|| crate::t!("another device").to_string()), person: text(&by["who"]["name"]),
            colour: by["who"]["colour"].as_i64().unwrap_or(0).max(0) as usize, mine: me.is_some() && by["who"]["id"].as_str() == me, since,
        }
    }

    pub fn words(&self) -> String {
        match (self.mine, &self.person) {
            (true, _) => crate::tf!("inuse.nowPlayingOn", "device" => &self.device),
            (_, Some(p)) => crate::tf!("inuse.watchingOnNow", "name" => p, "device" => &self.device),
            _ => crate::tf!("inuse.streamOnNow", "device" => &self.device),
        }
    }
}

#[derive(Default)]
pub struct InUse {
    /// It plays from memory while its connection is made again. True: because the provider says its stream is taken.
    pub mending: Option<bool>,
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
struct Asked { #[serde(default)] holder: Option<Holder>, #[serde(default)] verdict: Option<Slot>, #[serde(default)] ended: Option<Ended> }

/// What is wrong with the film's connection while it is played.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub since: std::time::Duration,
    /// The provider says that its stream is taken.
    pub busy: bool,
    /// The player has nothing left to play, and stands still.
    pub dry: bool,
}

/// What core knows of the playlist's stream (`Slot` in its logins.rs).
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    #[serde(rename = "free")]
    Free,
    /// One of the account's devices is on it.
    #[serde(rename = "ours")]
    Ours,
    /// Nobody is, but the provider still counts the last that was.
    #[serde(rename = "ended")]
    Counted,
    /// Something that isn't zedTV is.
    #[serde(rename = "others")]
    Elsewhere,
    #[serde(other)]
    Unknown,
}

/// The last of the account's own streams to stop, which the provider may go on counting for minutes.
#[derive(serde::Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Ended {
    pub name: String,
    pub here: bool,
    /// Ago, when core was asked.
    pub seconds: f64,
    /// How many it usually counts one for.
    pub usual: Option<f64>,
    /// It was a channel.
    pub live: bool,
    /// Nobody watched it: zedTV read a file, for its details or its intro.
    pub read: bool,
}

/// The provider refuses the stream though none of the account's devices is in the way: the player says so, and starts as
/// soon as it is let.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Waiting {
    pub since: f64,
    /// Core's word on the playlist's stream. None before it has answered.
    pub verdict: Option<Slot>,
    pub ended: Option<Ended>,
    heard_at: f64,
    again_at: f64,
    /// When it was last refused.
    refused_at: f64,
    /// It isn't refused: the connection to it is lost.
    pub lost: bool,
    /// Other copies have been looked for.
    looked: bool,
}

/// How long a film's connection is gone before the player says so while it plays on.
const MENDING_FOR: f64 = 2.0;
/// Said only once it has lasted this long: a skip is often refused for a moment.
const REFUSED_FOR: f64 = 3.0;
/// After this long another copy is looked for; sooner when core knows that the provider will take minutes yet.
const LOOK_ELSEWHERE: f64 = 30.0;
const LOOK_SOONER: f64 = 8.0;

impl Waiting {
    /// What it waits for, and what to expect. A line each, or they reach the seek bar on a phone.
    pub fn words(&self, now: f64) -> (String, String) {
        if self.lost { return (crate::t!("inuse.lostTitle").to_string(), crate::t!("inuse.lostBody").to_string()); }
        if self.verdict == Some(Slot::Elsewhere) { return (crate::t!("inuse.othersTitle").to_string(), crate::t!("inuse.othersBody").to_string()); }
        // It is refused, whatever the count says: that it's this copy's fault is only likely once that has lasted.
        if self.verdict == Some(Slot::Free) && now - self.since >= LOOK_ELSEWHERE { return (crate::t!("inuse.copyTitle").to_string(), crate::t!("inuse.copyBody").to_string()); }
        let Some(e) = &self.ended else { return (crate::t!("inuse.noStreamTitle").to_string(), crate::t!("inuse.startsByItself").to_string()) };
        let device = if e.name.is_empty() { crate::t!("another device") } else { e.name.as_str() };
        let title = if e.read {
            crate::t!("inuse.countingRead").to_string()
        } else if e.live && e.here {
            crate::t!("inuse.countingChannelHere").to_string()
        } else if e.live {
            crate::tf!("inuse.countingChannelOn", "device" => device)
        } else if e.here {
            crate::t!("inuse.countingWhatHere").to_string()
        } else {
            crate::tf!("inuse.countingWhatOn", "device" => device)
        };
        let body = match self.left(now) {
            Some(l) if l > 90.0 => crate::tp!("inuse.startsWithinMinutes", (l / 60.0).ceil() as u64),
            Some(l) if l > 0.0 => crate::t!("inuse.startsWithinMinuteOrTwo").to_string(),
            _ => crate::t!("inuse.startsByItself").to_string(),
        };
        (title, body)
    }

    /// How many seconds it will usually be yet. None: that isn't known.
    fn left(&self, now: f64) -> Option<f64> {
        let e = self.ended.as_ref()?;
        Some(e.usual? - e.seconds - (now - self.heard_at))
    }

    /// Whether it's time to look for a copy that doesn't need this playlist.
    fn look_elsewhere(&self, now: f64) -> bool {
        let long = !matches!(self.verdict, Some(Slot::Free | Slot::Elsewhere)) && self.left(now).is_some_and(|l| l > 60.0);
        !self.looked && self.verdict.is_some() && now - self.since >= if long { LOOK_SOONER } else { LOOK_ELSEWHERE }
    }

    /// Whether another copy on the same playlist could do better: not while it is the playlist's stream that is missing.
    pub fn same_playlist_may_work(&self) -> bool { self.verdict == Some(Slot::Free) }

    /// It is this stream that doesn't open: core has said all this while that the playlist's stream is free.
    pub fn only_this(&self, now: f64) -> bool { self.verdict == Some(Slot::Free) && now - self.since >= LOOK_ELSEWHERE }

    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub fn sample(verdict: Slot, ended: Option<Ended>, now: f64) -> Waiting {
        Waiting { since: now, verdict: Some(verdict), ended, heard_at: now, again_at: f64::MAX, refused_at: now, lost: false, looked: true }
    }
}

/// Where the player opens what it plays: refused while another device has the stream, unless that one was stopped.
/// `beside`: this is one pane of a Multiview session, so core keeps the other panes' rows on the same login.
pub fn address(key: &str, take: bool, beside: bool) -> String {
    net::url(&format!("/api/direct?k={}{}{}", enc(key), if take { "" } else { "&ask=1" }, if beside { "&beside=1" } else { "" }))
}

impl Play {
    pub fn address(&self) -> String { self.item.room_media.clone().unwrap_or_else(|| address(&self.item.media_key, self.in_use.take, false)) }
    /// A failure isn't one yet: it may be that another device has the stream.
    pub fn asking(&self) -> bool { self.in_use.asking }
    /// What is wrong with the connection of the film that plays.
    pub fn line(&self) -> Option<Line> {
        #[cfg(not(target_arch = "wasm32"))]
        if !self.item.media_key.starts_with("live|") { return crate::film::line_key(&self.item.media_key); }
        None
    }
    /// For how long the provider has refused it because its stream is taken.
    pub fn refused(&self) -> Option<f64> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Live streams are never kept as films, and poll asks this on every frame.
            if !self.item.media_key.starts_with("live|") {
                return crate::film::busy_key(&self.item.media_key).map(|t| t.as_secs_f64());
            }
        }
        None
    }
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

    /// `take`: the device that had the stream was just told to stop, so nobody is asked.
    pub fn new(take: bool) -> InUse { InUse { take, ..Default::default() } }

    /// Made up, for looking at the sign.
    pub fn sample_mending(&mut self, busy: bool) { (self.mending, self.again_at) = (Some(busy), f64::MAX); }

    /// Someone made up, for looking at the card: nobody is asked about them.
    pub fn sample(&mut self, h: Holder) { (self.holder, self.again_at, self.asking) = (Some(h), f64::MAX, false); }

    /// For another try at opening it.
    pub fn again(&mut self) { *self = InUse { take: self.take, refused: self.refused, ..Default::default() }; }
}

impl State {
    /// Asks core who is in the way of what has just been opened.
    pub fn ask_who_plays(&mut self) {
        let Some(p) = &mut self.play else { return };
        if p.in_use.take && p.waits.is_none() || p.in_use.again_at == f64::MAX { return; }
        p.in_use.asking = true;
        let key = p.item.media_key.clone();
        // Refused for this long: what was counted before that is no news.
        let refused = p.waits.as_ref().map_or_else(String::new, |w| format!("&refused={}", (self.clock - w.since).max(0.0).ceil() as u64));
        net::get(&self.handle, &format!("/api/logins/ask?k={}{refused}", enc(&key)), move |s, r: Result<Asked, String>, tx| {
            let now = s.clock;
            let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key && p.in_use.asking) else { return };
            p.in_use.asking = false;
            // An older server doesn't know the question; one that can't answer holds up nothing.
            let holder = r.ok().and_then(|r| {
                if let Some(w) = p.waits.as_mut().filter(|w| w.again_at != f64::MAX) { (w.verdict, w.ended, w.heard_at) = (r.verdict, r.ended, now); }
                r.holder
            });
            match holder {
                Some(h) if !p.opened || p.waits.is_some() => {
                    let (first, button) = (p.in_use.holder.is_none(), h.first());
                    p.error = Some(h.words());
                    p.waits = None;
                    p.retry_at = 0.0;
                    p.in_use.again_at = now + AGAIN;
                    p.in_use.holder = Some(h);
                    #[cfg(engine)]
                    { flush_tap(p); reset_tap(p); p.video = None; }
                    if first && crate::haptics::waited() { crate::haptics::say(crate::haptics::Feel::Refused); }
                    if first { tx.focus_when_shown(button, true); }
                }
                // It has stopped there by itself.
                None if p.in_use.holder.is_some() && !p.in_use.stopping => s.retry_playback(),
                None if p.in_use.refused && !p.in_use.take => { p.in_use.take = true; s.retry_playback(); }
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

    /// Whether the provider is refusing what is being played, and what is said of it meanwhile. True when that changed.
    pub fn poll_waiting(&mut self, now: f64) -> bool {
        let Some(p) = &mut self.play else { return false };
        if p.waits.as_ref().is_some_and(|w| w.again_at == f64::MAX) { return false; }
        if p.in_use.mending.is_some() && p.in_use.again_at == f64::MAX { return false; }
        let line = p.line();
        // It plays on from memory meanwhile: a sign in the corner says so, and only what stands still is covered.
        let mending = line.filter(|l| p.opened && p.error.is_none() && !p.stalled() && l.since.as_secs_f64() >= MENDING_FOR).map(|l| l.busy);
        let signed = std::mem::replace(&mut p.in_use.mending, mending) != mending;
        let lost = line.is_some_and(|l| !l.busy && l.dry);
        let refused = p.refused();
        if refused.is_some() { p.refused_at = now; }
        // A live channel is opened anew each time, and between two refusals there's a moment without one.
        #[cfg(engine)]
        let tried = p.busy_tries > 1;
        #[cfg(not(engine))]
        let tried = false;
        let refused = refused.is_some_and(|t| t >= REFUSED_FOR) || lost || p.retry_at > 0.0 || tried;
        let lately = refused || p.waits.as_ref().is_some_and(|w| now - w.refused_at < 8.0);
        if p.in_use.holder.is_some() || p.gave_up() || !lately || !(p.loading() || p.stalled() || p.retry_at > 0.0) { return p.waits.take().is_some() || signed; }
        let new = p.waits.is_none();
        let w = p.waits.get_or_insert_with(|| Waiting { since: now, ..Default::default() });
        if refused { w.refused_at = now; }
        w.lost = lost;
        if w.look_elsewhere(now) {
            w.looked = true;
            p.fallback_requested = p.item.tmdb.is_some();
        }
        if now >= w.again_at && !p.in_use.asking {
            w.again_at = now + 2.0 * AGAIN;
            self.ask_who_plays();
        }
        new || signed
    }

    /// Core heard that what plays elsewhere changed: whoever waits here for that asks now, not at the next turn.
    pub fn others_moved_on(&mut self) {
        if let Some(p) = self.play.as_mut().filter(|p| p.in_use.holder.is_some() && p.in_use.again_at != f64::MAX) { p.in_use.again_at = 0.0; }
    }

    /// Has the other device let go of the stream, then plays here.
    pub fn stop_it_there(&mut self) {
        #[cfg(engine)]
        if self.multiview.is_some() && self.mv_holder.is_some() && self.mv_holder_key.is_some() {
            self.stop_mv_holder();
            return;
        }
        let Some(p) = &mut self.play else { return };
        let Some(h) = p.in_use.holder.clone().filter(|_| !p.in_use.stopping) else { return };
        (p.in_use.stopping, p.in_use.failed) = (true, None);
        let key = p.item.media_key.clone();
        let body = serde_json::json!({ "k": h.plays(&key), "device": h.device, "mine": h.mine }).to_string();
        net::post_then(&self.handle, "/api/logins/stop", body, move |s, r, tx| {
            let now = s.clock;
            let Some(p) = s.play.as_mut().filter(|p| p.item.media_key == key && p.in_use.stopping) else { return };
            // One's own on a device that sleeps or is gone doesn't hold this up: if it plays after all, the provider says so.
            if h.mine || r.as_ref().is_ok_and(|v| v["ok"] == true) {
                p.in_use.take = true;
                s.retry_playback();
            } else {
                let why = r.ok().and_then(|v| v["error"].as_str().map(str::to_string));
                p.in_use.stopping = false;
                p.in_use.failed = Some(why.unwrap_or_else(|| crate::tf!("inuse.couldNotStop", "device" => &h.name)));
                p.in_use.again_at = now + AGAIN;
            }
            tx.wake_after(std::time::Duration::from_millis(16));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(who: &str, more: &str) -> Holder {
        serde_json::from_str::<Asked>(&format!(r#"{{"holder":{{"device":"d","name":"Living room TV","title":"Dune","detail":"2021","kind":"play","paused":false,"pausedFor":null,"canStop":true,"seconds":40,"heard":2,"blocks":true,"far":false,"who":{who},"art":null{more}}}}}"#)).unwrap().holder.unwrap()
    }

    #[test]
    fn whoever_is_in_the_way_is_named_with_what_they_watch() {
        let _locale = crate::i18n::lock_locale();
        // An older app doesn't say who.
        let h = asked("null", "");
        assert_eq!((h.words().as_str(), h.place().as_str(), h.first()), ("Living room TV is watching Dune", "2021", "in-use-leave"));
        assert_eq!(Holder { title: String::new(), ..h.clone() }.words(), "Living room TV is using your playlist’s stream");
        let sam = asked(r#"{"id":"ab","name":"Sam","colour":2}"#, r#","mine":false"#);
        assert_eq!((sam.words().as_str(), sam.place().as_str(), sam.first()), ("Sam is watching Dune", "On Living room TV, 2021", "in-use-leave"));
        assert_eq!(Holder { paused: true, ..sam }.words(), "Sam has Dune paused");
        let me = asked(r#"{"id":"main","name":"","colour":0}"#, r#","mine":true"#);
        assert_eq!((me.words().as_str(), me.first()), ("You’re watching Dune", "in-use-take"));
        assert_eq!(Holder { can_stop: false, ..me }.first(), "in-use-leave");
        // It is told to stop what it plays, not what is wanted here.
        assert_eq!(Holder { key: "movie|p|9".into(), ..Default::default() }.plays("movie|p|1"), "movie|p|9");
        assert_eq!(Holder::default().plays("movie|p|1"), "movie|p|1", "an older server doesn't say");
        assert!(serde_json::from_str::<Asked>(r#"{"holder":null}"#).unwrap().holder.is_none());
        let mut u = InUse::default();
        assert!(!u.refused("5XX: 503") && u.refused("Playback failed (HTTP 409)") && !u.refused("409"), "asked about once");
        assert!(address("live|a|1", false, false).ends_with("/api/direct?k=live%7Ca%7C1&ask=1") && !address("live|a|1", true, false).contains("ask"));
    }

    /// A Multiview pane asks beside its others, so core does not replace their gate rows when it opens.
    #[test]
    fn a_multiview_pane_asks_beside_its_others() {
        assert!(address("live|a|1", false, true).ends_with("/api/direct?k=live%7Ca%7C1&ask=1&beside=1"));
        assert!(address("live|a|1", true, true).ends_with("/api/direct?k=live%7Ca%7C1&beside=1"));
        assert!(!address("live|a|1", true, true).contains("ask=1"), "a takeover still asks nobody");
    }

    #[test]
    fn a_provider_that_refuses_is_explained() {
        let _locale = crate::i18n::lock_locale();
        let of = |json: &str| { let a = serde_json::from_str::<Asked>(json).unwrap(); Waiting { verdict: a.verdict, ended: a.ended, heard_at: 10.0, ..Default::default() } };
        let w = of(r#"{"holder":null,"verdict":"ended","ended":{"name":"Jask’s PC","here":false,"seconds":40,"usual":302}}"#);
        assert_eq!(w.words(10.0), ("Your provider is still counting what was stopped on Jask’s PC".into(), "This starts by itself, usually within 5 minutes.".into()));
        assert_eq!(w.words(130.0).1, "This starts by itself, usually within 3 minutes.");
        assert_eq!(w.words(250.0).1, "This starts by itself, usually within a minute or two.");
        assert_eq!(w.words(900.0).1, "This starts by itself.", "past the usual, nothing is promised");
        assert_eq!(of(r#"{"holder":null,"verdict":"ended","ended":{"name":"X","here":true,"seconds":1,"usual":null}}"#).words(10.0), ("Your provider is still counting what you stopped here".into(), "This starts by itself.".into()));
        assert_eq!(of(r#"{"verdict":"ended","ended":{"name":"TV","here":false,"seconds":1,"usual":70,"live":true}}"#).words(10.0).0, "Your provider is still counting the channel stopped on TV");
        assert_eq!(of(r#"{"verdict":"ended","ended":{"name":"X","here":true,"seconds":1,"usual":300,"read":true}}"#).words(10.0).0, "Your provider is still counting a file zedTV checked");
        // Minutes to go: a copy from elsewhere is looked for soon. Nearly there, or not known: after half a minute.
        assert!(Waiting { since: 10.0, ..w.clone() }.look_elsewhere(19.0) && !Waiting { since: 10.0, ..w.clone() }.look_elsewhere(15.0));
        assert!(!Waiting { since: 230.0, ..w.clone() }.look_elsewhere(239.0) && Waiting { since: 230.0, ..w.clone() }.look_elsewhere(261.0));
        assert_eq!(of(r#"{"holder":null,"verdict":"others","ended":null}"#).words(10.0).0, "Something else is using your playlist");
        // An older server says only who is in the way.
        assert_eq!(of(r#"{"holder":null}"#).words(10.0).0, "Your provider has no free stream yet");
        assert!(of(r#"{"verdict":"free"}"#).same_playlist_may_work() && !w.same_playlist_may_work());
        // A channel whose own stream is refused gives way to the next in time; one that waits its turn never does.
        assert!(of(r#"{"verdict":"free"}"#).only_this(31.0) && !of(r#"{"verdict":"free"}"#).only_this(5.0) && !w.only_this(900.0));
    }

    #[test]
    fn who_took_the_stream_is_said() {
        let _locale = crate::i18n::lock_locale();
        let by = serde_json::json!({ "name": "Jask’s PC", "who": { "id": "ab", "name": "Sam", "colour": 2 } });
        let t = Taken::new(&by, Some("main"), 1.0);
        assert!(!t.mine && t.words() == "Sam is watching on Jask’s PC now", "{}", t.words());
        assert_eq!(Taken::new(&by, Some("ab"), 1.0).words(), "Now playing on Jask’s PC");
        assert_eq!(Taken::new(&serde_json::Value::Null, Some("ab"), 1.0).words(), "Your playlist’s stream is on another device now", "from an older app");
    }

    #[test]
    fn the_words_of_a_stream_in_use_follow_the_chosen_language() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        struct English;
        impl Drop for English { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
        let _english = English;
        let h = asked(r#"{"id":"ab","name":"Sam","colour":2}"#, r#","mine":false"#);
        let ended = Ended { name: "Jask’s PC".into(), here: false, seconds: 40.0, usual: Some(302.0), live: false, read: false };
        let w = Waiting { verdict: Some(Slot::Counted), ended: Some(ended), heard_at: 10.0, ..Default::default() };
        let by = serde_json::json!({ "name": "Jask’s PC", "who": { "id": "ab", "name": "Sam", "colour": 2 } });
        let t = Taken::new(&by, Some("main"), 1.0);
        crate::i18n::install(crate::i18n::LanguagePref::Es);
        assert_eq!((h.words().as_str(), h.place().as_str()), ("Sam está viendo Dune", "En Living room TV, 2021"));
        assert_eq!(w.words(10.0), ("Tu proveedor aún cuenta lo detenido en Jask’s PC".into(), "Esto empieza solo, normalmente en 5 minutos.".into()));
        assert_eq!(t.words(), "Sam está viendo en Jask’s PC ahora");
        crate::i18n::install(crate::i18n::LanguagePref::De);
        assert_eq!(h.words(), "Sam schaut Dune");
        assert_eq!(w.words(10.0).1, "Das startet von selbst, meist in 5 Minuten.");
        assert_eq!(t.words(), "Sam schaut jetzt auf Jask’s PC");
    }

    fn card(h: Holder, size: (f32, f32)) -> rune::Runtime<State> {
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.play(Playing { title: "Dune".into(), media_key: "movie|a|1".into(), ..Default::default() }, vec![]);
        let (p, first) = (s.play.as_mut().unwrap(), h.first());
        (p.error, p.in_use.holder) = (Some(h.words()), Some(h));
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        rt.update(|_, tx| tx.focus_when_shown(first, true));
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        rt
    }

    #[test]
    fn ok_leaves_someone_elses_film_alone_and_moves_your_own() {
        let _locale = crate::i18n::lock_locale();
        let long = "A very long programme name that has to take two lines on a small window";
        let h = |mine| Holder { device: "d".into(), name: "Living room TV".into(), title: long.into(), can_stop: true, mine, who: serde_json::json!({ "id": "ab", "name": "Sam", "colour": 2 }), ..Default::default() };
        for size in [(960.0, 540.0), (390.0, 780.0), (780.0, 360.0)] {
            let mut rt = card(h(false), size);
            for key in ["in-use-leave", "in-use-take"] {
                let r = rt.presented(key).expect("the button is shown").0;
                assert!(r[0] >= 0.0 && r[0] + r[2] <= size.0 && r[1] > 0.0 && r[1] + r[3] <= size.1, "{size:?} {key}: {r:?}");
            }
            assert_eq!(rt.core().focused_key().as_deref(), Some("in-use-leave"));
            rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert!(rt.state.play.is_none(), "Sam goes on watching");
        }
        let mut rt = card(h(true), (960.0, 540.0));
        assert_eq!(rt.core().focused_key().as_deref(), Some("in-use-take"));
        rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.play.as_ref().unwrap().in_use.stopping, "OK moves it here");
    }
}
