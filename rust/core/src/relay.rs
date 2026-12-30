//! Who is watching, between devices that aren't on one network. The account server passes a message of type "presence"
//! on to the account's other devices, stores nothing, and can't read it: it is sealed with the account key, as the
//! older app's (AccountManager.announce) is. It sees which device sends, when, and how much.
//!
//! Sent when something starts, stops or pauses, and once a minute while it plays. While nothing does, only that the app is
//! in front: when it comes there and every few minutes, so no other device reads from a playlist's one stream then. A device
//! that has just connected asks the others. Only what is watched goes this way, and "stop it there": that names
//! the play it means, so one that comes late or twice can't end a later play. And a TV's box to type in: that one is
//! open and what it's for, said when it opens, is typed in or closes, and back to it the text, for that box only. A device
//! that hears of one and can be asked to type for it says so, once, and the TV can ask it (typing.rs).

use crate::handoff::CastItem;
use crate::Core;
use jasktv_engine::crypto::{self, AccountKey};
use jasktv_engine::random_hex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often a play is told of again.
const AGAIN: Duration = Duration::from_secs(60);
/// How often it is told again that the app is in front. Much less than others wait for (`skips::QUIET`).
const FRONT: Duration = Duration::from_secs(5 * 60);
/// How long after connecting an app knows its account.
const SETTLED: Duration = Duration::from_secs(6);
/// The account server drops longer ones (16 KB, with what it adds) without a word.
const MOST: usize = 8 * 1024;

/// What was last heard from a device that isn't linked: the play it named, when by its own clock, and when by ours.
struct Far {
    play: String,
    at: i64,
    heard: Instant,
    /// The box it has open to type in, and what the device is called.
    text: Option<Value>,
    /// It can be asked to type for a box here: {remoteOn}, the device its remote is open on.
    reach: Option<Value>,
    name: String,
}

#[derive(Default)]
struct State {
    /// What plays here: its media key and the random name this play goes by.
    play: Option<(String, String)>,
    /// What was last sent: play, title, paused.
    said: Option<(String, String, bool)>,
    said_at: Option<Instant>,
    /// When it was last told that the app is in front, while it is.
    front_at: Option<Instant>,
    /// The box to type in that was last sent, and when by this device's clock.
    said_text: Option<Value>,
    text_at: i64,
    /// A box opened on a TV that is away: it is told whether this device can type for it, and again when that changes.
    reach_due: bool,
    said_reach: Option<Value>,
    reach_at: i64,
    /// Another device asked, or this one has just connected: say it (again) now.
    ask: bool,
    /// When to ask a second time: at its start an app doesn't know its account's devices and playlists yet.
    ask_later: Option<Instant>,
    again: bool,
    answered: Option<Instant>,
    /// Stops to send, already sealed.
    stops: Vec<String>,
    far: HashMap<String, Far>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(STATE.lock().unwrap().get_or_insert_with(State::default))
}

fn clip(s: &str, most: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(most).collect()
}

/// What this device's player has open, without where it is in it.
fn playing(presence: &Value) -> Option<(CastItem, String, String, bool)> {
    let mut item: CastItem = serde_json::from_value(presence["item"].clone()).ok()?;
    item.media_key()?;
    let text = |k: &str| clip(presence[k].as_str().unwrap_or(""), 200);
    let title = if text("title").is_empty() { clip(&item.title, 200) } else { text("title") };
    (item.title, item.position_ms, item.duration_ms) = (title.clone(), 0, 0);
    Some((item, title, text("detail"), presence["playing"] == false))
}

/// Whether the player moved on to something the other networks are told of: it says where it is every second.
pub fn differs(was: &Value, now: &Value) -> bool {
    ["remote", "item/id", "item/playlist", "item/kind", "title", "playing", "textEntry/field", "textEntry/typed", "textEntry/asked", "askable", "remoteOn"].iter().any(|k| {
        let at = |v: &Value| v.pointer(&format!("/{k}")).cloned();
        at(was) != at(now)
    })
}

/// The box this TV has open to type in, without what is in it.
fn text_entry(presence: &Value) -> Option<Value> {
    let te = &presence["textEntry"];
    let text = |k: &str| clip(te[k].as_str().unwrap_or(""), 80);
    te.is_object().then(|| json!({ "title": text("title"), "label": text("label"), "field": text("field"), "secure": te["secure"] == true, "typed": te["typed"] == true, "asked": te["asked"].as_str().map(|a| clip(a, 80)) }))
}

/// Whether this device can be asked to type for another, and which its remote is open on.
fn reach(presence: &Value) -> Option<Value> {
    (presence["askable"] == true).then(|| json!({ "remoteOn": presence["remoteOn"].as_str().map(|d| clip(d, 80)) }))
}

/// What is new in what a device away from here said.
struct Change { box_opened: bool, can_be_asked: bool }

impl State {
    fn far_says(&mut self, from: &str, new: Far) -> Option<Change> {
        let was = self.far.get(from);
        let field = |f: &Far| f.text.as_ref().map(|t| t["field"].clone());
        let change = Change {
            box_opened: new.text.is_some() && was.and_then(field) != field(&new),
            can_be_asked: was.and_then(|f| f.reach.as_ref()) != new.reach.as_ref(),
        };
        self.reach_due |= change.box_opened;
        self.far.insert(from.to_string(), new);
        Some(change)
    }

    /// The message to send now, if there is something to say. `me`: this device's id and name.
    fn next(&mut self, presence: &Value, me: (&str, &str), key: &AccountKey, clock: i64) -> Option<String> {
        let now = playing(presence);
        let media = now.as_ref().and_then(|(i, ..)| i.media_key());
        match (&self.play, media) {
            (Some((was, _)), Some(is)) if *was == is => {}
            (_, Some(is)) => self.play = Some((is, random_hex(16))),
            (_, None) => self.play = None,
        }
        let play = self.play.as_ref().map(|(_, id)| id.clone());
        let say = play.clone().zip(now.as_ref()).map(|(id, (_, title, _, paused))| (id, title.clone(), *paused));
        let due = say.is_some() && self.said_at.is_none_or(|at| at.elapsed() >= AGAIN);
        let front = presence["remote"] == true;
        if !front { self.front_at = None; }
        let due_front = front && self.front_at.is_none_or(|at| at.elapsed() >= FRONT);
        let asked_again = std::mem::take(&mut self.again);
        let answer = asked_again && say.is_some();
        let text = text_entry(presence);
        // Told on asking too: a phone that has just connected hasn't heard of it.
        let answer = answer || (asked_again && text.is_some());
        // Only while a TV away has a box open: nobody else needs to know.
        let needed = self.far.values().any(|f| f.text.is_some() && f.heard.elapsed() < crate::typing::LONGEST);
        let reach = reach(presence).filter(|_| needed);
        if !needed { self.said_reach = None; }
        let due_reach = std::mem::take(&mut self.reach_due) && reach.is_some();
        let answer = answer || due_reach || reach != self.said_reach;
        // Whoever can type for this box says so when they hear of it. What they said for the last one may no longer be so.
        let field = |t: &Option<Value>| t.as_ref().map(|t| t["field"].clone());
        if text.is_some() && field(&text) != field(&self.said_text) { for f in self.far.values_mut() { f.reach = None; } }
        if say == self.said && text == self.said_text && !due && !answer && !due_front && !self.ask {
            return None;
        }
        let mut p = json!({ "device": me.0, "name": clip(me.1, 60), "at": clock });
        if front { (p["front"], self.front_at) = (json!(true), Some(Instant::now())); }
        if let (Some((item, title, detail, paused)), Some(id)) = (now, &play) {
            p["title"] = json!(title);
            p["detail"] = json!(detail);
            p["kind"] = json!(item.kind);
            p["playing"] = json!(!paused);
            p["item"] = json!(item);
            for k in ["who", "art"] { if !presence[k].is_null() { p[k] = presence[k].clone(); } }
            p["play"] = json!(id);
        }
        if let Some(t) = &text {
            (p["textEntry"], p["deviceKind"], p["who"], self.text_at) = (t.clone(), json!("tv"), presence["who"].clone(), clock);
        }
        if let Some(r) = &reach {
            (p["askable"], p["remoteOn"], self.reach_at) = (json!(true), r["remoteOn"].clone(), clock);
        }
        self.said_reach = reach;
        self.said_text = text;
        // The shape the older app sends and reads (Announce): it shows these in its device list.
        let sealed = crypto::seal(key, "presence", me.0, &json!({ "now": p, "ask": std::mem::take(&mut self.ask) }).to_string());
        (self.said, self.said_at) = (say, Some(Instant::now()));
        Some(json!({ "t": "presence", "sealed": sealed }).to_string()).filter(|m| m.len() <= MOST)
    }

    /// Whether `text` is for the box that is open here now: the same one its sender heard of, not long ago.
    fn typed_here(&self, text: &Value, me: &str, from: &str, clock: i64) -> bool {
        let open = self.said_text.as_ref().is_some_and(|t| t["field"] == text["field"]);
        let heard = text["seen"].as_i64().is_some_and(|t| t <= self.text_at && clock - t < crate::typing::LONGEST.as_millis() as i64);
        open && heard && text["to"] == me && text["from"] == from && text["text"].is_string()
    }

    /// Whether `ask` is for this device, from one that heard not long ago that it can be asked.
    fn asked_here(&self, ask: &Value, me: &str, from: &str, clock: i64) -> bool {
        let heard = ask["seen"].as_i64().is_some_and(|t| t > 0 && t <= self.reach_at && clock - t < crate::typing::LONGEST.as_millis() as i64);
        heard && ask["to"] == me && ask["from"] == from && ask["askText"].is_object()
    }

    /// Whether a stop that names `play`, and when we last said we play it, is meant for what plays here now.
    fn means_this(&self, stop: &Value, me: &str, from: &str, clock: i64) -> bool {
        // [seen] is this device's own time, sent back: no other clock counts.
        let fresh = stop["seen"].as_i64().is_some_and(|t| (0..3 * 60_000).contains(&(clock - t)));
        fresh && stop["to"] == me && stop["from"] == from && self.play.as_ref().is_some_and(|(_, id)| stop["play"] == **id)
    }
}

/// What the live connection has to send now.
pub fn outgoing(core: &Core) -> Vec<String> {
    let Some((me, key)) = core.link.identity() else { return Vec::new() };
    let mut presence = if core.link.in_app() { crate::lanpeer::local_presence() } else { Value::Null };
    if presence.is_object() { presence["who"] = core.link.who(); }
    let name = core.link.name();
    with(|s| {
        if s.ask_later.is_some_and(|at| at <= Instant::now()) {
            (s.ask, s.ask_later) = (true, None);
        }
        let mut out = std::mem::take(&mut s.stops);
        for f in crate::faults::outgoing(&name) {
            out.push(json!({ "t": "presence", "stop": crypto::seal(&key, "stop", &me, &json!({ "from": me, "fault": f }).to_string()) }).to_string());
        }
        out.extend(s.next(&presence, (&me, &name), &key, crate::link::now_ms()));
        out
    })
}

/// The live connection is there (again): what plays elsewhere is asked for, and what plays here is said.
pub fn connected() {
    crate::faults::connected();
    with(|s| {
        (s.ask, s.ask_later, s.said, s.said_at, s.said_text) = (true, Some(Instant::now() + SETTLED), None, None, None);
        (s.said_reach, s.front_at) = (None, None);
    });
}

/// Asks the other devices now what they play.
pub fn ask() {
    with(|s| s.ask = true);
    wake();
}

/// How long until something is to be sent though nothing happens.
pub fn until_next() -> Duration {
    with(|s| {
        let again = s.said.as_ref().and(s.said_at).map(|at| at + AGAIN);
        let next = [s.ask_later, again, s.front_at.map(|at| at + FRONT)].into_iter().flatten().min();
        next.map_or(Duration::MAX, |at| at.saturating_duration_since(Instant::now()) + Duration::from_millis(20))
    })
}

/// A message the account server passed on.
pub fn received(core: &Core, text: &str) {
    let Ok(m) = serde_json::from_str::<Value>(text) else { return };
    let (Some(from), Some((me, key))) = (m["from"].as_str(), core.link.identity()) else { return };
    if from == me || !core.lan.allowed(from) {
        return;
    }
    // Sealed for its sender's id: one that another device sent doesn't open.
    let open = |k: &str, kind: &str| crypto::open(&key, kind, from, m[k].as_str()?).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    if let Some(stop) = open("stop", "stop") {
        if stop["fault"].is_object() {
            crate::faults::heard(&stop["fault"]);
            return;
        }
        // An older app finds no play it names in one of these.
        if core.link.in_app() && with(|s| s.typed_here(&stop, &me, from, crate::link::now_ms())) {
            crate::lanpeer::receive(json!({ "type": "text", "from": from, "field": stop["field"], "text": stop["text"], "submit": stop["submit"] }));
            return;
        }
        if core.link.in_app() && with(|s| s.asked_here(&stop, &me, from, crate::link::now_ms())) {
            crate::typing::asked(from, &stop["askText"]);
            return;
        }
        // The app knows its own question by the name it gave it.
        if core.link.in_app() && stop["textAsked"].is_object() && stop["to"] == me && stop["from"] == from {
            crate::lanpeer::receive(json!({ "type": "textAsked", "from": from, "ask": stop["textAsked"]["ask"], "how": stop["textAsked"]["how"] }));
            return;
        }
        if core.link.in_app() && with(|s| s.means_this(&stop, &me, from, crate::link::now_ms())) {
            crate::lanpeer::receive(json!({ "type": "release", "from": from, "by": stop["by"] }));
        }
        return;
    }
    let Some(said) = open("sealed", "presence") else { return };
    if said["ask"] == true {
        // Once in a while: a device whose connection keeps breaking asks every time.
        let mine = with(|s| {
            let due = s.answered.is_none_or(|at| at.elapsed() > Duration::from_secs(4));
            if due {
                (s.answered, s.again) = (Some(Instant::now()), true);
            }
            due
        });
        if mine {
            wake();
        }
    }
    let p = &said["now"];
    // What a linked device says over its link is newer.
    if p["device"] != from || core.lan.linked().iter().any(|d| d == from) {
        return;
    }
    let at = p["at"].as_i64().unwrap_or(0);
    let news = with(|s| {
        if s.far.get(from).is_some_and(|f| f.at > at && f.heard.elapsed() < Duration::from_secs(300)) {
            return None;
        }
        let play = p["play"].as_str().unwrap_or("").to_string();
        s.far_says(from, Far { play, at, heard: Instant::now(), text: text_entry(p), reach: reach(p), name: clip(p["name"].as_str().unwrap_or(""), 60) })
    });
    if let Some(change) = news {
        if p["front"] == true { crate::skips::note_away(); }
        if core.link.in_app() { crate::typing::heard(&me, from, p); }
        if change.can_be_asked { crate::lanpeer::receive(json!({ "type": "box" })); }
        if change.box_opened { wake(); }
        crate::logins::heard_far(core, from, p);
    }
}

/// Whether what `device` plays can be stopped from here, over the account server.
pub fn can_stop(device: &str) -> bool {
    with(|s| s.far.get(device).is_some_and(|f| !f.play.is_empty() && f.heard.elapsed() < AGAIN * 2))
}

/// The boxes to type in that are open on devices away from here: the device, its name, and the box.
pub fn texts() -> Vec<(String, String, Value)> {
    with(|s| s.far.iter().filter(|(_, f)| f.heard.elapsed() < crate::typing::LONGEST).filter_map(|(id, f)| Some((id.clone(), f.name.clone(), f.text.clone()?))).collect())
}

/// The devices away from here that can be asked to type for a box open here: the device, its name, and {remoteOn}.
pub fn reachable() -> Vec<(String, String, Value)> {
    with(|s| s.far.iter().filter(|(_, f)| f.heard.elapsed() < crate::typing::LONGEST).filter_map(|(id, f)| Some((id.clone(), f.name.clone(), f.reach.clone()?))).collect())
}

/// Asks `device` to type for the box open here (typing.rs). False: it never said it can be asked.
pub fn send_ask(core: &Core, device: &str, ask: &Value) -> bool { send_sealed(core, device, "askText", ask, |f| f.reach.is_some()) }

/// Tells `device` whether a person here was asked to type for it.
pub fn send_answer(core: &Core, device: &str, answer: &Value) -> bool { send_sealed(core, device, "textAsked", answer, |f| f.text.is_some()) }

/// An older app finds neither a play nor text in one of these.
fn send_sealed(core: &Core, device: &str, what: &str, value: &Value, can: impl FnOnce(&Far) -> bool) -> bool {
    let Some((me, key)) = core.link.identity() else { return false };
    let sent = with(|s| {
        let Some(at) = s.far.get(device).filter(|f| f.heard.elapsed() < crate::typing::LONGEST && can(f)).map(|f| f.at) else { return false };
        let sealed = json!({ "from": me, "to": device, "seen": at, what: value });
        s.stops.push(json!({ "t": "presence", "stop": crypto::seal(&key, "stop", &me, &sealed.to_string()) }).to_string());
        true
    });
    if sent { wake(); }
    sent
}

/// Sends `device` what was typed here for the box it said it has open. False: it has none, or another by now.
pub fn send_text(core: &Core, device: &str, command: &Value) -> bool {
    let (Some((me, key)), Some(text)) = (core.link.identity(), command["text"].as_str().filter(|_| crate::typing::fits(&command["text"]))) else { return false };
    let sent = with(|s| {
        let Some((at, open)) = s.far.get(device).filter(|f| f.heard.elapsed() < crate::typing::LONGEST).and_then(|f| Some((f.at, f.text.as_ref()?))) else { return false };
        if open["field"] != command["field"] { return false; }
        let typed = json!({ "from": me, "to": device, "seen": at, "field": command["field"], "text": text, "submit": command["submit"] == true });
        s.stops.push(json!({ "t": "presence", "stop": crypto::seal(&key, "stop", &me, &typed.to_string()) }).to_string());
        true
    });
    if sent { wake(); }
    sent
}

/// Has `device` let go of what it last said it plays. False: it said nothing lately.
pub fn stop(core: &Core, device: &str, by: &Value) -> bool {
    let Some((me, key)) = core.link.identity().filter(|_| can_stop(device)) else { return false };
    let sent = with(|s| {
        let Some(f) = s.far.get(device) else { return false };
        let stop = json!({ "from": me, "to": device, "play": f.play, "seen": f.at, "by": by });
        s.stops.push(json!({ "t": "presence", "stop": crypto::seal(&key, "stop", &me, &stop.to_string()) }).to_string());
        true
    });
    wake();
    sent
}

/// Ends the live connection's wait: something may have to be sent.
pub fn wake() {
    if let Some(w) = WAKER.lock().unwrap().as_ref() {
        let _ = w.send(&[1]);
    }
}

static WAKER: Mutex<Option<std::net::UdpSocket>> = Mutex::new(None);

/// Waits until the live connection has something to read or something to send, however long nothing happens: a phone
/// isn't woken to look.
pub struct Waiter(std::net::UdpSocket);

impl Waiter {
    pub fn new() -> Option<Waiter> {
        let mine = std::net::UdpSocket::bind("127.0.0.1:0").ok()?;
        let other = std::net::UdpSocket::bind("127.0.0.1:0").ok()?;
        other.connect(mine.local_addr().ok()?).ok()?;
        mine.connect(other.local_addr().ok()?).ok()?;
        mine.set_nonblocking(true).ok()?;
        other.set_nonblocking(true).ok()?;
        *WAKER.lock().unwrap() = Some(other);
        Some(Waiter(mine))
    }

    /// False: `most` went by and nothing came.
    pub fn wait(&self, stream: &std::net::TcpStream, most: Duration) -> bool {
        let came = poll(stream, &self.0, most);
        let mut b = [0; 16];
        while self.0.recv(&mut b).is_ok() {}
        came
    }
}

#[cfg(unix)]
fn poll(a: &std::net::TcpStream, b: &std::net::UdpSocket, most: Duration) -> bool {
    use std::os::fd::AsRawFd;
    #[repr(C)]
    struct Fd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    extern "C" {
        fn poll(fds: *mut Fd, n: std::ffi::c_ulong, timeout: i32) -> i32;
    }
    // POLLIN
    let mut fds = [a.as_raw_fd(), b.as_raw_fd()].map(|fd| Fd { fd, events: 1, revents: 0 });
    // SAFETY: two entries laid out as struct pollfd, of sockets that outlive the call.
    unsafe { poll(fds.as_mut_ptr(), 2, most.as_millis() as i32) != 0 }
}

#[cfg(windows)]
fn poll(a: &std::net::TcpStream, b: &std::net::UdpSocket, most: Duration) -> bool {
    use std::os::windows::io::AsRawSocket;
    #[repr(C)]
    struct Fd {
        fd: usize,
        events: i16,
        revents: i16,
    }
    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAPoll(fds: *mut Fd, n: u32, timeout: i32) -> i32;
    }
    // POLLRDNORM
    let mut fds = [a.as_raw_socket(), b.as_raw_socket()].map(|s| Fd { fd: s as usize, events: 0x100, revents: 0 });
    // SAFETY: two entries laid out as WSAPOLLFD, of sockets that outlive the call.
    unsafe { WSAPoll(fds.as_mut_ptr(), 2, most.as_millis() as i32) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: AccountKey = [7; 32];
    fn film(id: &str, playing: bool) -> Value {
        json!({ "title": "A film", "detail": "", "playing": playing, "positionMs": 5, "item": { "kind": "movie", "playlist": "p", "id": id, "title": "A film", "positionMs": 5, "durationMs": 9 } })
    }
    fn read(m: &str) -> Value {
        let m: Value = serde_json::from_str(m).unwrap();
        assert_eq!(m["t"], "presence");
        serde_json::from_str(&crypto::open(&KEY, "presence", "tv", m["sealed"].as_str().unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn only_changes_are_said_and_nothing_while_nothing_plays() {
        let mut s = State::default();
        let mut say = |p: &Value| s.next(p, ("tv", "TV"), &KEY, 1000);
        assert_eq!(say(&json!({})), None);
        let first = say(&film("1", true)).unwrap();
        // Whole words: sealed text is random, and has "tv" in it now and then.
        assert!(!first.contains("A film") && !first.contains("\"tv\""), "sealed");
        let first = read(&first);
        assert_eq!((&first["now"]["title"], &first["now"]["item"]["positionMs"], &first["now"]["at"]), (&"A film".into(), &0.into(), &1000.into()));
        assert_eq!(say(&film("1", true)), None);
        let paused = read(&say(&film("1", false)).unwrap());
        assert!(paused["now"]["playing"] == false && paused["now"]["play"] == first["now"]["play"], "the same play");
        let next = read(&say(&film("2", true)).unwrap());
        assert_ne!(next["now"]["play"], first["now"]["play"]);
        assert!(read(&say(&json!({ "remote": true })).unwrap())["now"]["item"].is_null(), "it ended");
        assert_eq!(say(&json!({})), None);
        assert_ne!(read(&say(&film("2", true)).unwrap())["now"]["play"], next["now"]["play"], "the same film again is another play");
        s.said_at = Instant::now().checked_sub(AGAIN);
        assert!(s.next(&film("2", true), ("tv", "TV"), &KEY, 1000).is_some(), "once a minute");
    }

    #[test]
    fn an_app_in_front_with_nothing_playing_says_so_now_and_then() {
        let mut s = State::default();
        let front = json!({ "remote": true });
        let mut say = |s: &mut State, p: &Value| s.next(p, ("tv", "TV"), &KEY, 1000).map(|m| read(&m)["now"].clone());
        let first = say(&mut s, &front).unwrap();
        assert!(first["front"] == true && first["item"].is_null() && first["title"].is_null(), "only that");
        assert_eq!(say(&mut s, &front), None);
        s.front_at = Instant::now().checked_sub(FRONT);
        assert!(say(&mut s, &front).is_some(), "every few minutes");
        assert_eq!(say(&mut s, &json!({})), None, "leaving is not told");
        assert!(say(&mut s, &front).is_some(), "coming back is");
    }

    #[test]
    fn a_player_going_on_wakes_nobody() {
        let mut later = film("1", true);
        later["positionMs"] = json!(1005);
        later["item"]["positionMs"] = json!(1005);
        assert!(!differs(&film("1", true), &later) && differs(&json!({}), &json!({ "remote": true })));
        assert!(differs(&film("1", true), &film("1", false)) && differs(&film("1", true), &film("2", true)));
        assert!(differs(&Value::Null, &film("1", true)) && differs(&film("1", true), &Value::Null));
    }

    #[test]
    fn a_box_to_type_in_is_told_without_what_is_in_it_and_takes_text_for_itself_only() {
        let mut s = State::default();
        let tv = |field: &str, typed: bool| json!({ "who": { "id": "sam" }, "textEntry": { "title": "Edit field", "label": "Password", "field": field, "secure": true, "typed": typed, "text": "hunter2" } });
        let sent = s.next(&tv("pl-pass", false), ("tv", "TV"), &KEY, 1_000).unwrap();
        assert!(!sent.contains("Password"), "sealed");
        let said = read(&sent);
        assert_eq!((&said["now"]["textEntry"]["label"], &said["now"]["who"]["id"], &said["now"]["deviceKind"]), (&"Password".into(), &"sam".into(), &"tv".into()));
        assert!(!said.to_string().contains("hunter2"));
        assert_eq!(s.next(&tv("pl-pass", false), ("tv", "TV"), &KEY, 1_500), None);
        let text = |field: &str, from: &str, seen: i64| json!({ "from": from, "to": "tv", "seen": seen, "field": field, "text": "abc" });
        assert!(s.typed_here(&text("pl-pass", "phone", 1_000), "tv", "phone", 60_000));
        assert!(!s.typed_here(&text("pl-user", "phone", 1_000), "tv", "phone", 60_000), "another box");
        assert!(!s.typed_here(&text("pl-pass", "tablet", 1_000), "tv", "phone", 60_000), "another sender");
        assert!(!s.typed_here(&text("pl-pass", "phone", 1_000), "tv", "phone", 1_000 + 601_000), "kept back");
        assert!(!s.means_this(&text("pl-pass", "phone", 1_000), "tv", "phone", 1_000), "and it stops nothing");
        assert!(differs(&tv("pl-pass", false), &tv("pl-pass", true)) && differs(&tv("pl-pass", true), &json!({})) && !differs(&tv("a", true), &tv("a", true)));
        assert_eq!(read(&s.next(&tv("pl-pass", true), ("tv", "TV"), &KEY, 2_000).unwrap())["now"]["textEntry"]["typed"], true);
        assert!(read(&s.next(&json!({}), ("tv", "TV"), &KEY, 3_000).unwrap())["now"]["textEntry"].is_null(), "closed");
        assert!(!s.typed_here(&text("pl-pass", "phone", 2_000), "tv", "phone", 4_000));
    }

    #[test]
    fn a_device_away_says_it_can_type_only_while_a_tv_needs_it() {
        let mut s = State::default();
        let here = |askable: bool, on: Option<&str>| json!({ "askable": askable, "remoteOn": on });
        let say = |s: &mut State, p: &Value, clock: i64| s.next(p, ("tv", "Phone"), &KEY, clock).map(|m| read(&m)["now"].clone());
        assert_eq!(say(&mut s, &here(true, None), 1_000), None, "no box is open anywhere");
        let far = |field: Option<&str>| Far { play: String::new(), at: 5, heard: Instant::now(), text: field.map(|f| json!({ "field": f })), reach: None, name: "TV".into() };
        assert!(s.far_says("telly", far(Some("search"))).unwrap().box_opened);
        let said = say(&mut s, &here(true, None), 2_000).unwrap();
        assert!(said["askable"] == true && said["remoteOn"].is_null() && said["textEntry"].is_null(), "{said}");
        assert_eq!(say(&mut s, &here(true, None), 2_500), None, "once");
        assert_eq!(say(&mut s, &here(true, Some("telly")), 3_000).unwrap()["remoteOn"], "telly", "its remote opened");
        assert!(say(&mut s, &here(false, None), 4_000).unwrap()["askable"].is_null(), "it can't any more");
        assert_eq!(say(&mut s, &here(false, None), 4_500), None);
        // A question counts for what it said last, for ten minutes.
        assert!(say(&mut s, &here(true, None), 5_000).is_some());
        let ask = |seen: i64, from: &str| json!({ "from": from, "to": "me", "seen": seen, "askText": { "ask": "1", "field": "search" } });
        assert!(s.asked_here(&ask(5_000, "telly"), "me", "telly", 6_000));
        assert!(!s.asked_here(&ask(5_000, "other"), "me", "telly", 6_000) && !s.asked_here(&ask(5_000, "telly"), "you", "telly", 6_000));
        assert!(!s.asked_here(&ask(5_000, "telly"), "me", "telly", 606_000), "kept back");
        assert!(!s.asked_here(&ask(9_000, "telly"), "me", "telly", 9_500), "of a time that wasn't said");
        // An older app takes it for neither text nor a stop.
        assert!(!s.typed_here(&ask(5_000, "telly"), "me", "telly", 6_000) && !s.means_this(&ask(5_000, "telly"), "me", "telly", 6_000));
        assert!(!s.far_says("telly", far(Some("search"))).unwrap().box_opened && !s.far_says("telly", far(None)).unwrap().box_opened);
        assert!(s.far_says("telly", far(Some("search"))).unwrap().box_opened, "opened again");
        let mut can = far(None);
        can.reach = Some(json!({ "remoteOn": null }));
        assert!(s.far_says("phone", can).unwrap().can_be_asked);
    }

    #[test]
    fn a_long_title_still_goes() {
        let mut p = film("1", true);
        (p["title"], p["detail"]) = (json!("Ж".repeat(9000)), json!("Ж".repeat(9000)));
        assert!(State::default().next(&p, ("tv", &"n".repeat(500)), &KEY, 1).is_some());
    }

    #[test]
    fn whose_profile_watches_is_told_too() {
        let mut p = film("1", true);
        (p["who"], p["art"]) = (json!({ "id": "ab", "name": "Sam", "colour": 2 }), json!("/poster.jpg"));
        let said = read(&State::default().next(&p, ("tv", "TV"), &KEY, 1_000).unwrap());
        assert_eq!((&said["now"]["who"], &said["now"]["art"]), (&p["who"], &p["art"]));
    }

    #[test]
    fn a_stop_ends_only_the_play_it_names() {
        let mut s = State::default();
        let id = read(&s.next(&film("1", true), ("tv", "TV"), &KEY, 1_000).unwrap())["now"]["play"].clone();
        let stop = json!({ "from": "phone", "to": "tv", "play": id, "seen": 1_000 });
        assert!(s.means_this(&stop, "tv", "phone", 30_000));
        assert!(!s.means_this(&stop, "tv", "tablet", 30_000), "another sender");
        assert!(!s.means_this(&stop, "phone", "phone", 30_000), "for another device");
        assert!(!s.means_this(&stop, "tv", "phone", 1_000 + 3 * 60_000), "kept back");
        s.next(&json!({}), ("tv", "TV"), &KEY, 2_000);
        assert!(!s.means_this(&stop, "tv", "phone", 30_000), "nothing plays");
        s.next(&film("1", true), ("tv", "TV"), &KEY, 3_000);
        assert!(!s.means_this(&stop, "tv", "phone", 30_000), "a later play of the same film");
    }

    #[test]
    fn a_wait_ends_when_woken() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let w = Waiter::new().unwrap();
        assert!(!w.wait(&stream, Duration::from_millis(30)));
        wake();
        wake();
        let t = Instant::now();
        assert!(w.wait(&stream, Duration::from_secs(5)) && t.elapsed() < Duration::from_secs(1));
        assert!(!w.wait(&stream, Duration::from_millis(30)), "once");
        use std::io::Write;
        l.accept().unwrap().0.write_all(b"x").unwrap();
        assert!(w.wait(&stream, Duration::from_secs(5)));
    }
}
