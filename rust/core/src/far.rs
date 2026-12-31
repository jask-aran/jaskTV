//! The devices' link (lanpeer.rs) between two that aren't on one network: the same frames, carried sealed over the account
//! server's live connection, which passes them on, stores nothing and can't read them. So who has a playlist's stream is
//! settled between a phone on a train, a laptop at a friend's and the computer at home as it is in one house: they say what
//! they have open, ask the home server before they read, and tell each other to let go.
//!
//! A device that comes into use greets the others ("hello", with a number of its own); one that hears it answers with its
//! number, and each then puts the other's in every frame, which also counts up: nothing old can be played back. The link is
//! kept while one of the two is in use, and lapses when both have been still for a while, so idle devices send nothing.
//! Where the home network links the two, that is used instead. An older app doesn't answer, and is told the older way (relay.rs).

use crate::Core;
use jasktv_engine::crypto::{self, AccountKey};
use jasktv_engine::random_hex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often a device says again what it does, while either is in use.
const BEAT: Duration = Duration::from_secs(20);
/// One not heard from for this long is no longer linked.
const LAPSE: Duration = Duration::from_secs(70);
/// The account server drops longer messages (16 KB, with what it adds) without a word.
const MOST: usize = 15 * 1024;
/// How much of an answer goes in one frame: sealed, and with its quotes escaped, it still fits.
pub(crate) const PIECE: usize = 4 * 1024;
/// Longer answers aren't sent this way.
pub(crate) const LONGEST: usize = 256 * 1024;

struct Peer {
    /// Its number.
    theirs: String,
    /// It has shown that it knows ours, so it is there now.
    proven: bool,
    /// It hasn't heard yet what this device does.
    new: bool,
    heard: Instant,
    server: bool,
    in_use: bool,
}

struct State {
    mine: String,
    peers: HashMap<String, Peer>,
    /// How many frames were sent, to anyone, and the last one's number from each device under the number it goes by. Both
    /// outlast a link: it may have lapsed on one side only.
    sent: u64,
    got: HashMap<String, (String, u64)>,
    queue: Vec<String>,
    greet: bool,
    /// When it's said again with nobody linked, and which time that is.
    again: Option<(Instant, usize)>,
    in_use: bool,
    said: Value,
    said_at: Option<Instant>,
}

impl Default for State {
    fn default() -> Self {
        State { mine: random_hex(16), peers: HashMap::new(), sent: 0, got: HashMap::new(), queue: Vec::new(), greet: false, in_use: false, said: Value::Null, said_at: None, again: None }
    }
}

/// When a greeting nobody answered is said again.
const AGAIN: [Duration; 3] = [Duration::from_secs(7), Duration::from_secs(20), Duration::from_secs(60)];

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T { f(STATE.lock().unwrap().get_or_insert_with(State::default)) }

/// Its app is in front, or something is open in its player.
fn in_use(presence: &Value) -> bool { presence["remote"] == true || presence["item"].is_object() || presence["title"].is_string() }

/// What came in a message.
#[derive(Debug, PartialEq)]
enum Heard {
    Nothing,
    /// There is something to send.
    Send,
    /// A frame of a linked device, and whether it is the first that says it is the home server.
    Frame(Value, bool),
}

impl State {
    fn wrap(me: &str, key: &AccountKey, v: &Value) -> Option<String> {
        Some(json!({ "t": "presence", "link": crypto::seal(key, "link", me, &v.to_string()) }).to_string()).filter(|m| m.len() <= MOST)
    }

    fn send(&mut self, me: &str, key: &AccountKey, device: &str, mut f: Value) -> bool {
        let Some(p) = self.peers.get(device).filter(|p| p.proven) else { return false };
        self.sent += 1;
        (f["sid"], f["n"]) = (json!(p.theirs), json!(self.sent));
        let Some(m) = State::wrap(me, key, &f) else { return false };
        self.queue.push(m);
        true
    }

    fn receive(&mut self, me: &str, key: &AccountKey, from: &str, f: Value) -> Heard {
        let known = f["sid"] == self.mine.as_str();
        if let Some(theirs) = f["hello"].as_str() {
            let answer = f["sid"].is_null();
            if theirs.is_empty() || !(answer || known) { return Heard::Nothing; }
            let new = || Peer { theirs: theirs.into(), proven: false, new: false, heard: Instant::now(), server: false, in_use: false };
            let p = self.peers.entry(from.to_string()).or_insert_with(new);
            if p.theirs != theirs { *p = new(); }
            if answer {
                self.queue.extend(State::wrap(me, key, &json!({ "hello": self.mine, "sid": theirs })));
            } else {
                (p.proven, p.new, p.heard) = (true, true, Instant::now());
            }
            return Heard::Send;
        }
        if !known { return Heard::Nothing; }
        let Some(p) = self.peers.get_mut(from) else {
            // Its link had lapsed here, not there.
            self.greet = true;
            return Heard::Send;
        };
        let last = self.got.get(from).filter(|(of, _)| *of == p.theirs).map_or(0, |(_, n)| *n);
        let Some(n) = f["n"].as_u64().filter(|n| *n > last) else { return Heard::Nothing };
        self.got.insert(from.to_string(), (p.theirs.clone(), n));
        p.heard = Instant::now();
        if !p.proven { (p.proven, p.new) = (true, true); }
        if f["presence"].is_object() { p.in_use = in_use(&f["presence"]); }
        let server = f["server"] == true && !p.server;
        p.server |= server;
        Heard::Frame(f, server)
    }

    /// Those that lapsed: which, and whether it was the home server.
    fn lapsed(&mut self) -> Vec<(String, bool)> {
        let gone: Vec<_> = self.peers.iter().filter(|(_, p)| p.heard.elapsed() >= LAPSE).map(|(id, p)| (id.clone(), p.proven, p.server)).collect();
        gone.iter().for_each(|(id, ..)| { self.peers.remove(id); });
        gone.into_iter().filter(|(_, proven, _)| *proven).map(|(id, _, server)| (id, server)).collect()
    }

    fn active(&self) -> bool { self.in_use || self.peers.values().any(|p| p.proven && p.in_use) }

    /// Queues what is due. `state`: the frame that says what this device does.
    fn next(&mut self, me: &str, key: &AccountKey, presence: &Value, state: impl FnOnce() -> Value) {
        let now = in_use(presence);
        self.greet |= now && !self.in_use;
        self.in_use = now;
        // One that didn't know this device yet drops its greeting: with nobody linked it's said again, a few times.
        if self.greet { self.again = now.then(|| (Instant::now() + AGAIN[0], 1)); }
        if let Some((_, n)) = self.again.filter(|(at, _)| *at <= Instant::now()) {
            self.greet |= now && !self.peers.values().any(|p| p.proven);
            self.again = AGAIN.get(n).filter(|_| self.greet).map(|t| (Instant::now() + *t, n + 1));
        }
        if std::mem::take(&mut self.greet) { self.queue.extend(State::wrap(me, key, &json!({ "hello": self.mine }))); }
        let due = crate::relay::differs(&self.said, presence) || (self.active() && self.said_at.is_none_or(|at| at.elapsed() >= BEAT));
        let to: Vec<String> = self.peers.iter().filter(|(_, p)| p.proven && (due || p.new)).map(|(id, _)| id.clone()).collect();
        if due { (self.said, self.said_at) = (presence.clone(), Some(Instant::now())); }
        if to.is_empty() { return; }
        let f = state();
        for id in to {
            self.send(me, key, &id, f.clone());
            if let Some(p) = self.peers.get_mut(&id) { p.new = false; }
        }
    }
}

/// The devices linked this way now.
pub(crate) fn peers() -> Vec<String> {
    with(|s| s.peers.iter().filter(|(_, p)| p.proven && p.heard.elapsed() < LAPSE).map(|(id, _)| id.clone()).collect())
}

/// The home server, when it is linked this way.
pub(crate) fn server() -> Option<String> {
    with(|s| s.peers.iter().filter(|(_, p)| p.proven && p.server && p.heard.elapsed() < LAPSE).map(|(id, _)| id.clone()).min())
}

pub(crate) fn send(me: &str, key: &AccountKey, device: &str, f: Value) -> bool {
    let sent = with(|s| s.send(me, key, device, f));
    if sent { crate::relay::wake(); }
    sent
}

/// The others are greeted: the live connection is there (again), or a device left the home network.
pub(crate) fn greet() { with(|s| s.greet = true); }

/// The home network links the two now.
pub(crate) fn forget(device: &str) { with(|s| s.peers.remove(device)); }

/// What the live connection has to send of this now.
pub(crate) fn outgoing(core: &Core, me: &str, key: &AccountKey) -> Vec<String> {
    let presence = if core.link.in_app() { crate::lanpeer::local_presence() } else { Value::Null };
    for (id, server) in with(State::lapsed) { core.lan.far_gone(&id, server); }
    // Nobody linked needs no frame: building one reads the recorder state, and on a TV that can spawn `df`.
    let state = with(|s| s.peers.values().any(|p| p.proven)).then(|| core.lan.state(me));
    with(|s| {
        s.next(me, key, &presence, move || state.unwrap_or_else(|| core.lan.state(me)));
        std::mem::take(&mut s.queue)
    })
}

/// How long until something is to be sent, or a link lapses, though nothing happens.
pub(crate) fn until_next() -> Duration {
    with(|s| {
        if !s.queue.is_empty() || s.greet || s.peers.values().any(|p| p.proven && p.new) { return Duration::ZERO; }
        let beat = s.said_at.filter(|_| s.active() && !s.peers.is_empty()).map(|at| at + BEAT);
        let lapse = s.peers.values().map(|p| p.heard + LAPSE).min();
        [beat, lapse, s.again.map(|(at, _)| at)].into_iter().flatten().min().map_or(Duration::MAX, |at| at.saturating_duration_since(Instant::now()) + Duration::from_millis(20))
    })
}

/// A message the account server passed on from `from`, one of the account's devices.
pub(crate) fn received(core: &Core, me: &str, key: &AccountKey, from: &str, sealed: &str) {
    let Some(f) = crypto::open(key, "link", from, sealed).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return };
    if core.lan.near().iter().any(|d| d == from) { return; }
    match with(|s| s.receive(me, key, from, f)) {
        Heard::Nothing => {}
        Heard::Send => crate::relay::wake(),
        Heard::Frame(f, server) => {
            if server { crate::away::offer(from); crate::logins::server_changed(); }
            core.lan.take(me, from, &f, true);
            if with(|s| s.peers.get(from).is_some_and(|p| p.new)) { crate::relay::wake(); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: AccountKey = [7; 32];

    fn bare_core(dir: &std::path::Path) -> std::sync::Arc<Core> {
        let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("shared"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
        let services = std::sync::Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let images = std::sync::Arc::new(crate::images::Images::new(dir.join("images"), 0));
        let meta = std::sync::Arc::new(crate::meta::Meta::new(dir.join("meta")));
        let anime = crate::anime::Anime::nobody(&dir.join("anime"));
        let search = crate::search::Search::new(crate::Config::default(), services.clone());
        std::sync::Arc::new(Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: Vec::new(),
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images, meta, anime, library: None, media: None, api: crate::api::Api::new(dir.join("api")),
        })
    }

    static FAR_GLOBAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn reset_global() {
        with(|s| {
            s.queue.clear();
            s.peers.clear();
            s.greet = false;
            s.again = None;
            s.in_use = false;
            s.said = Value::Null;
            s.said_at = None;
        });
    }

    /// With no far device linked there is no frame to build: a greeting must not read the recorder state for a peer
    /// that will never see it.
    #[test]
    fn an_idle_account_link_greets_without_building_presence() {
        let _one = FAR_GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_global();
        let dir = std::env::temp_dir().join(format!("jasktv-far-idle-{}-{}", std::process::id(), random_hex(4)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = bare_core(&dir);
        greet();
        crate::lanpeer::clear_state_builds();
        let out = outgoing(&core, "me", &KEY);
        reset_global();
        assert_eq!(out.len(), 1, "the greeting is queued");
        assert_eq!(crate::lanpeer::state_builds(), 0, "nothing was sent, so no presence was built");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A proven far peer gets a frame carrying this device's presence and recorder state, built once for it.
    #[test]
    fn a_linked_peer_gets_a_frame_with_presence_and_recorder_state() {
        let _one = FAR_GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_global();
        let dir = std::env::temp_dir().join(format!("jasktv-far-peer-{}-{}", std::process::id(), random_hex(4)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = bare_core(&dir);
        core.lan.hold(&core);
        with(|s| {
            s.peers.insert("peer-1".into(), Peer { theirs: "sid".into(), proven: true, new: true, heard: Instant::now(), server: false, in_use: false });
        });
        crate::lanpeer::clear_state_builds();
        let out = outgoing(&core, "me", &KEY);
        let builds = crate::lanpeer::state_builds();
        reset_global();
        let opened: Vec<Value> = out.iter().filter_map(|m| {
            let m: Value = serde_json::from_str(m).ok()?;
            if m["t"].as_str() != Some("presence") { return None; }
            let text = crypto::open(&KEY, "link", "me", m["link"].as_str()?).ok()?;
            serde_json::from_str::<Value>(&text).ok()
        }).collect();
        drop(core);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(out.len(), 1, "the linked peer gets one frame");
        assert_eq!(builds, 1, "the frame built this device's state once");
        let frame = opened.first().expect("a sealed frame the peer can open");
        assert_eq!(frame["presence"]["device"].as_str(), Some("me"), "the frame carries this device's presence");
        assert!(frame["presence"]["canRecord"].is_boolean() && frame["presence"]["free"].is_number(), "and its recorder state: {}", frame["presence"]);
    }

    /// Two devices and the messages between them. What each took as frames.
    struct Two { a: State, b: State, pa: Value, pb: Value }
    impl Two {
        fn run(&mut self) -> (Vec<Value>, Vec<Value>) {
            let (mut to_a, mut to_b) = (vec![], vec![]);
            for _ in 0..6 {
                self.a.next("a", &KEY, &self.pa, || json!({ "presence": self.pa }));
                self.b.next("b", &KEY, &self.pb, || json!({ "presence": self.pb, "server": true }));
                for m in std::mem::take(&mut self.a.queue) { if let Heard::Frame(f, _) = pass(&mut self.b, "b", "a", &m) { to_b.push(f); } }
                for m in std::mem::take(&mut self.b.queue) { if let Heard::Frame(f, _) = pass(&mut self.a, "a", "b", &m) { to_a.push(f); } }
            }
            (to_a, to_b)
        }
    }
    fn pass(to: &mut State, me: &str, from: &str, m: &str) -> Heard {
        let m: Value = serde_json::from_str(m).unwrap();
        to.receive(me, &KEY, from, serde_json::from_str(&crypto::open(&KEY, "link", from, m["link"].as_str().unwrap()).unwrap()).unwrap())
    }

    #[test]
    fn a_device_that_comes_into_use_links_itself_to_an_idle_one_and_it_lapses_after() {
        let mut t = Two { a: State::default(), b: State::default(), pa: json!({}), pb: json!({}) };
        assert_eq!(t.run(), (vec![], vec![]), "nobody in use: nothing is sent");
        t.pa = json!({ "remote": true });
        let (to_a, to_b) = t.run();
        assert!(to_b.iter().any(|f| f["presence"]["remote"] == true), "home hears that it is in use: {to_b:?}");
        assert!(to_a.iter().any(|f| f["server"] == true) && t.a.peers["b"].server, "and says that it is the server");
        assert_eq!(t.run(), (vec![], vec![]), "said once");
        assert!(t.b.active(), "home keeps the link while the other is in use");
        t.pa = json!({ "remote": true, "title": "A film", "item": { "id": "1" } });
        assert_eq!(t.run().1.len(), 1, "what it plays is told at once");
        t.pa = json!({});
        assert_eq!(t.run().1.len(), 1, "and that it stopped");
        assert!(!t.a.active() && !t.b.active());
        for p in t.b.peers.values_mut() { p.heard = Instant::now().checked_sub(LAPSE).unwrap(); }
        assert_eq!(t.b.lapsed(), [("a".to_string(), false)]);
        t.pa = json!({ "remote": true });
        let (to_a, to_b) = t.run();
        assert!(t.b.peers["a"].proven && !to_a.is_empty() && !to_b.is_empty(), "it comes back by itself, though it had lapsed on one side only");
    }

    #[test]
    fn a_greeting_nobody_heard_is_said_again() {
        let mut a = State::default();
        let on = json!({ "remote": true });
        let mut said = |a: &mut State, p: &Value| { a.next("a", &KEY, p, || json!({})); std::mem::take(&mut a.queue).len() };
        assert_eq!((said(&mut a, &on), said(&mut a, &on)), (1, 0));
        for n in 1..=3 {
            assert_eq!(a.again.map(|x| x.1), Some(n));
            a.again = Some((Instant::now(), n));
            assert_eq!((said(&mut a, &on), said(&mut a, &on)), (1, 0), "time {n}");
        }
        assert_eq!(a.again, None, "and then no more");
        a.again = Some((Instant::now(), 1));
        assert_eq!((said(&mut a, &json!({})), a.again), (0, None), "nobody uses it any more");
    }

    #[test]
    fn an_old_frame_or_one_for_someone_else_does_nothing() {
        let mut t = Two { a: State::default(), b: State::default(), pa: json!({ "remote": true }), pb: json!({}) };
        t.run();
        assert!(t.a.send("a", &KEY, "b", json!({ "command": { "type": "release" } })));
        let m = t.a.queue.pop().unwrap();
        assert!(matches!(pass(&mut t.b, "b", "a", &m), Heard::Frame(..)));
        assert_eq!(pass(&mut t.b, "b", "a", &m), Heard::Nothing, "the same again");
        assert_eq!(pass(&mut State::default(), "c", "a", &m), Heard::Nothing, "another device");
        assert!(!t.a.send("a", &KEY, "c", json!({})), "not linked");
        assert!(!t.a.send("a", &KEY, "b", json!({ "body": "x".repeat(MOST) })), "too long to be passed on");
    }

    #[test]
    fn a_device_started_again_is_linked_anew() {
        let mut t = Two { a: State::default(), b: State::default(), pa: json!({ "remote": true }), pb: json!({}) };
        t.run();
        t.b = State::default();
        t.b.greet = true;
        t.run();
        assert!(t.b.peers["a"].proven && t.a.peers["b"].proven);
        assert!(t.b.send("b", &KEY, "a", json!({ "ping": 1 })) && matches!(pass(&mut t.a, "a", "b", &t.b.queue.pop().unwrap()), Heard::Frame(..)));
    }

    #[test]
    fn a_piece_of_an_answer_always_fits() {
        let mut t = Two { a: State::default(), b: State::default(), pa: json!({ "remote": true }), pb: json!({}) };
        t.run();
        assert!(t.b.send("b", &KEY, "a", json!({ "answer": 1, "body": "\"".repeat(PIECE), "last": false })));
    }
}
