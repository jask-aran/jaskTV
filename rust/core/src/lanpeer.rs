//! Core as a member of the devices' own home-network mesh (the app's `LanLink`): it announces itself like a device
//! (`_jasktv._tcp`, "jaskTV-<id>", TXT d = core's device id), answers the same sealed handshake, keeps links alive
//! with heartbeats, and serves bulk copies. So a phone or TV, even a build that knows nothing about core, copies
//! core's TMDB matches the way it copies another device's, over the link it already has.
//!
//! Frames are JSON lines sealed with the account key; see `jasktv_engine::lan` for the handshake. Before a connection
//! proves it holds the key it gets 5 s and 64 KB; at most 16 such connections at once.

use crate::home::{Got, Offer};
use crate::link::Link;
use crate::matcher::Matcher;
use jasktv_engine::crypto::{self, AccountKey};
use jasktv_engine::random_hex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_HELLO: u64 = 64 * 1024;
const MAX_FRAME: u64 = 8 * 1024 * 1024;

/// This core's platform label for device lists ("Windows", "Android", …).
fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "android" => "Android",
        "linux" => "Linux",
        other => other,
    }
}

// Private to the embedding process. No HTTP endpoint can impersonate an incoming command.
type Receiver = Arc<dyn Fn(Value) + Send + Sync>;
static RECEIVE: Mutex<Option<Receiver>> = Mutex::new(None);
static LOCAL: Mutex<Value> = Mutex::new(Value::Null);
static CHANGED: std::sync::Condvar = std::sync::Condvar::new();

pub fn on_remote_command(receive: impl Fn(Value) + Send + Sync + 'static) {
    // Android can recreate the Activity while core survives. The previous Rune host
    // silently drops updates after it closes, including requests to release a stream.
    *RECEIVE.lock().unwrap() = Some(Arc::new(receive));
}

pub fn set_presence(playing: Value) {
    crate::skips::note_front(playing["remote"] == true);
    let (far, logins) = {
        let mut local = LOCAL.lock().unwrap();
        let far = crate::relay::differs(&local, &playing);
        let logins = !same_apart_from_playback(&local, &playing);
        *local = playing;
        (far, logins)
    };
    CHANGED.notify_all();
    if logins {
        #[cfg(test)]
        LOGINS_NEWS.with(|c| c.set(c.get() + 1));
        crate::logins::news();
    }
    if far {
        crate::relay::wake();
    }
}

/// Whether `now` differs in anything the logins loops read, not only where a player has got to.
fn same_apart_from_playback(a: &Value, b: &Value) -> bool {
    let keep = |k: &str| !matches!(k, "positionMs" | "durationMs" | "at");
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            x.keys().filter(|k| keep(k.as_str())).count() == y.keys().filter(|k| keep(k.as_str())).count()
                && x.iter().filter(|(k, _)| keep(k.as_str()))
                    .all(|(k, v)| y.get(k.as_str()).is_some_and(|w| same_apart_from_playback(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(u, v)| same_apart_from_playback(u, v))
        }
        _ => a == b,
    }
}

#[cfg(test)]
thread_local! {
    static LOGINS_NEWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn logins_news_count() -> usize { LOGINS_NEWS.with(|c| c.get()) }

#[cfg(test)]
thread_local! {
    static STATE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn state_builds() -> usize { STATE_BUILDS.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn clear_state_builds() { STATE_BUILDS.with(|c| c.set(0)); }

/// Gives the app around this core a command from another device.
pub(crate) fn receive(command: Value) {
    let handler = RECEIVE.lock().unwrap().clone();
    if let Some(receive) = handler {
        receive(command);
    }
}

#[test]
fn release_reaches_the_recreated_app() {
    let (tx, rx) = std::sync::mpsc::channel();
    let old = tx.clone();
    on_remote_command(move |_| old.send("old").unwrap());
    on_remote_command(move |cmd| {
        assert_eq!(cmd["type"], "release");
        tx.send("current").unwrap();
    });
    receive(json!({"type": "release"}));
    *RECEIVE.lock().unwrap() = None;
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["current"]);
}

/// The linked devices hear from this one now, not at the next heartbeat.
pub(crate) fn say_now() {
    let _held = LOCAL.lock().unwrap();
    CHANGED.notify_all();
}

/// What the app around this core last said it is doing.
pub(crate) fn local_presence() -> Value {
    LOCAL.lock().unwrap().clone()
}

pub struct LanPeer {
    link: Arc<Link>,
    /// The core around this link, once it exists, for what only core knows (the recorder state in presence).
    core: OnceLock<std::sync::Weak<crate::Core>>,
    matcher: Arc<Matcher>,
    unproven: AtomicUsize,
    rtt: Mutex<HashMap<String, i64>>,
    /// This core's LAN HTTP base, announced in mDNS TXT ("h") when its HTTP listens on the LAN
    /// (the standalone server; embedded cores listen on loopback and announce nothing).
    http_base: Option<String>,
    /// Servers found announcing an "h" TXT: fullname -> (hostname, http base, last seen).
    discovered: Mutex<HashMap<String, (String, String, Instant)>>,
    /// Where each of the account's devices was last found on this network.
    found: Mutex<HashMap<String, std::net::SocketAddr>>,
    /// Each linked device's writer and its handshake number, so core can send it a remote command.
    writers: Mutex<HashMap<String, (Arc<Mutex<TcpStream>>, String)>>,
    /// The latest presence each device sent over its link (what it's playing), with when it arrived.
    presence: Mutex<HashMap<String, Value>>,
    /// What each linked device does for the others (home.rs), and when it last said so.
    offers: Mutex<HashMap<String, (Offer, Instant)>>,
    /// Questions sent to linked devices that wait for their answer: which device, and where its pieces go.
    asked: Mutex<HashMap<u64, (String, Sender<Value>)>>,
    questions: AtomicU64,
    /// Answers a linked device's question: a path of the few home.rs knows.
    answer: OnceLock<Box<dyn Fn(&str, Option<&Value>) -> Option<Got> + Send + Sync>>,
    answering: AtomicUsize,
    /// Told of each presence as it comes, with the device's id.
    heard: OnceLock<Box<dyn Fn(&str, &Value) + Send + Sync>>,
    /// The account's devices (GET /v1/me), refreshed at most once a minute.
    devices: Mutex<(Option<Instant>, Vec<Value>)>,
    /// Their ids as last read, kept on disk.
    roster: Mutex<Roster>,
}

/// The account's device ids as the account server last gave them, kept beside the caches: until this start has read
/// them (or with no internet), these are the devices linked to. A device taken off the account still holds its key, so
/// with no list at all nobody is let in.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Roster {
    #[serde(skip)]
    path: std::path::PathBuf,
    /// Whose list it is: this device's own id, new with every sign-in.
    me: String,
    ids: Vec<String>,
}

impl Roster {
    fn load(path: std::path::PathBuf) -> Self {
        let held: Roster = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Roster { path, ..held }
    }

    fn has(&self, me: &str, id: &str) -> bool {
        self.me == me && self.ids.iter().any(|d| d == id)
    }

    /// Takes the list just read; true when a device that was on it no longer is.
    fn update(&mut self, me: &str, mut ids: Vec<String>) -> bool {
        ids.sort();
        if self.me == me && self.ids == ids {
            return false;
        }
        let gone = self.me == me && self.ids.iter().any(|d| !ids.contains(d));
        self.me = me.to_string();
        self.ids = ids;
        let text = serde_json::to_string(self).unwrap_or_default();
        let tmp = self.path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
        gone
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// When each device's match table was last copied, kept on disk: an app that is opened ten times a day must not copy
/// ten times. A device that had nothing to give, or didn't answer, is asked again sooner.
#[derive(Default)]
struct Copies(HashMap<String, i64>);

impl Copies {
    const EVERY: i64 = 24 * 3_600_000;
    const RETRY: i64 = 10 * 60_000;

    fn load(path: &std::path::Path) -> Self {
        let read = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok());
        Copies(read.unwrap_or_default())
    }

    fn save(&self, path: &std::path::Path) {
        if let Ok(bytes) = serde_json::to_vec(&self.0) {
            let _ = crate::cache::atomic_write(path, &bytes);
        }
    }

    /// Kept as the time it is due again; one further off than a full round means the clock was moved back.
    fn due(&self, device: &str, source: &str, now: i64) -> bool {
        self.0
            .get(&format!("{device}/{source}"))
            .is_none_or(|at| now >= *at || *at - now > Self::EVERY)
    }

    fn note(&mut self, device: &str, source: &str, now: i64, copied: bool) {
        self.0.retain(|_, at| now - *at < 30 * Self::EVERY);
        let wait = if copied { Self::EVERY } else { Self::RETRY };
        self.0.insert(format!("{device}/{source}"), now + wait);
    }
}

impl LanPeer {
    /// Remembers the core this link belongs to; without it a frame still goes without its recorder state.
    pub(crate) fn hold(&self, core: &Arc<crate::Core>) {
        let _ = self.core.set(Arc::downgrade(core));
    }

    pub fn new(link: Arc<Link>, matcher: Arc<Matcher>, http_base: Option<String>) -> Arc<Self> {
        let lan = Arc::new(LanPeer {
            link,
            core: OnceLock::new(),
            matcher,
            unproven: AtomicUsize::new(0),
            rtt: Mutex::default(),
            writers: Mutex::new(HashMap::new()),
            presence: Mutex::new(HashMap::new()),
            heard: OnceLock::new(),
            offers: Mutex::default(),
            asked: Mutex::default(),
            questions: AtomicU64::new(1),
            answer: OnceLock::new(),
            answering: AtomicUsize::new(0),
            devices: Mutex::new((None, Vec::new())),
            roster: Mutex::new(Roster::load(
                crate::base_dir().join("cache").join("devices.json"),
            )),
            http_base,
            discovered: Mutex::new(HashMap::new()),
            found: Mutex::default(),
        });
        // Discovery browsing runs even unpaired (no mesh identity yet): collect every LAN server's
        // announced HTTP base so a fresh client can find a server to pair with, no typed address.
        if let Ok(daemon) = mdns_sd::ServiceDaemon::new() {
            crate::nearby::watch(&daemon, lan.link.clone());
            if let Ok(rx) = daemon.browse("_jasktv._tcp.local.") {
                let this = lan.clone();
                std::thread::spawn(move || {
                    let _daemon = daemon;
                    loop {
                        match rx.recv_timeout(Duration::from_secs(15)) {
                            Ok(mdns_sd::ServiceEvent::ServiceResolved(info)) => {
                                if let Some(h) = info.get_property_val_str("h") {
                                    let host = info.get_hostname();
                                    let name = if host.is_empty() {
                                        info.get_fullname().to_string()
                                    } else {
                                        host.trim_end_matches('.').to_string()
                                    };
                                    this.discovered.lock().unwrap().insert(
                                        info.get_fullname().to_string(),
                                        (name, h.to_string(), Instant::now()),
                                    );
                                }
                            }
                            Ok(mdns_sd::ServiceEvent::ServiceRemoved(_, name)) => {
                                this.discovered.lock().unwrap().remove(&name);
                            }
                            Ok(_) => {}
                            Err(_) => {
                                this.discovered.lock().unwrap().retain(|_, (_, _, seen)| {
                                    seen.elapsed() < Duration::from_secs(90)
                                })
                            }
                        }
                    }
                });
            }
        }
        lan
    }

    /// LAN servers announcing an HTTP base, freshest last seen first by name.
    pub fn discovered(&self) -> Vec<(String, String)> {
        let mut rows: Vec<(String, String)> = self
            .discovered
            .lock()
            .unwrap()
            .values()
            .filter(|(_, _, seen)| seen.elapsed() < Duration::from_secs(90))
            .map(|(name, url, _)| (name.clone(), url.clone()))
            .collect();
        rows.sort();
        rows.dedup();
        rows
    }

    /// Calls `heard` with each device's presence as it arrives.
    pub(crate) fn on_presence(&self, heard: impl Fn(&str, &Value) + Send + Sync + 'static) {
        let _ = self.heard.set(Box::new(heard));
    }

    pub(crate) fn on_ask(&self, answer: impl Fn(&str, Option<&Value>) -> Option<Got> + Send + Sync + 'static) {
        let _ = self.answer.set(Box::new(answer));
    }

    /// What the devices linked on this network, and heard from lately, do for others.
    pub(crate) fn offers(&self) -> Vec<(String, Offer)> {
        let near = self.near();
        let all = self.offers.lock().unwrap();
        all.iter().filter(|(id, (_, at))| near.contains(id) && at.elapsed() < crate::home::GONE).map(|(id, (o, _))| (id.clone(), *o)).collect()
    }

    /// The same with those linked over the account server, for what is short enough to come that way.
    pub(crate) fn offers_anywhere(&self) -> Vec<(String, Offer)> {
        let (mut out, far) = (self.offers(), crate::far::peers());
        let all = self.offers.lock().unwrap();
        out.extend(far.into_iter().filter_map(|id| all.get(&id).map(|(o, _)| (id.clone(), *o))));
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }

    /// Asks a linked device for `path`. None: it has no answer, the link closed, or `within` went by.
    pub(crate) fn ask(&self, device: &str, path: &str, within: Duration) -> Option<Got> { self.ask_with(device, path, None, within) }

    /// [`Self::ask`], with something to be taken there.
    pub(crate) fn ask_with(&self, device: &str, path: &str, body: Option<&Value>, within: Duration) -> Option<Got> {
        let until = Instant::now() + within;
        let n = self.questions.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        self.asked.lock().unwrap().insert(n, (device.to_string(), tx));
        let read = || {
            let mut question = json!({ "ask": n, "path": path });
            if let Some(b) = body { question["body"] = b.clone(); }
            if !self.send_to(device, question) {
                return None;
            }
            let mut got = Got::default();
            loop {
                let piece = rx.recv_timeout(until.saturating_duration_since(Instant::now())).ok()?;
                got.body.extend_from_slice(piece["body"].as_str()?.as_bytes());
                if got.body.len() > 4 << 20 {
                    return None;
                }
                if piece["last"] == true {
                    (got.delta, got.now) = (piece["delta"] == true, piece["now"].as_i64());
                    return Some(got);
                }
            }
        };
        let got = read();
        self.asked.lock().unwrap().remove(&n);
        got
    }

    /// Works out the answer on a thread of its own, and sends it in pieces: heartbeats and remote keys go in between.
    fn answer_to(self: &Arc<Self>, device: String, n: u64, path: String, body: Option<Value>, far: bool) {
        if self.answering.fetch_add(1, Ordering::SeqCst) >= 8 {
            self.answering.fetch_sub(1, Ordering::SeqCst);
            self.send_to(&device, json!({ "answer": n }));
            return;
        }
        let this = self.clone();
        std::thread::spawn(move || {
            // A panic in an answer must not use up its place.
            let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::away::asking(&device, || this.answer.get()?(&path, body.as_ref()))
            })).ok().flatten();
            this.answering.fetch_sub(1, Ordering::SeqCst);
            let Some((text, got)) = got.filter(|g| !far || g.body.len() <= crate::far::LONGEST).and_then(|g| Some((String::from_utf8(g.body.clone()).ok()?, g))) else {
                this.send_to(&device, json!({ "answer": n }));
                return;
            };
            for (piece, last) in pieces(&text, if far { crate::far::PIECE } else { PIECE }) {
                let mut f = json!({ "answer": n, "body": piece, "last": last });
                if last {
                    (f["delta"], f["now"]) = (json!(got.delta), json!(got.now));
                }
                if !this.send_to(&device, f) {
                    return;
                }
            }
        });
    }

    /// Devices linked to core right now, on this network or over the account server.
    pub fn linked(&self) -> Vec<String> {
        let mut all = self.near();
        all.extend(crate::far::peers().into_iter().filter(|d| self.allowed(d)));
        all.sort();
        all.dedup();
        all
    }

    /// Those on this network.
    pub(crate) fn near(&self) -> Vec<String> {
        self.writers.lock().unwrap().keys().cloned().collect()
    }

    /// Whether the account has other devices, as far as is known: true until the list was read.
    pub(crate) fn others(&self) -> bool {
        let d = self.devices.lock().unwrap();
        d.0.is_none() || d.1.is_empty() || d.1.len() > 1
    }

    /// Whether a linked device can be asked for a list: it has said what it offers, and where it is is known.
    pub(crate) fn has_lender(&self) -> bool {
        let found = self.found.lock().unwrap();
        self.offers().iter().any(|(id, _)| found.contains_key(id))
    }

    /// A playlist's list as a linked device has it, packed (gzip), and that device's name. The ones that offer most come first.
    pub(crate) fn list(&self, source: &str, action: &str) -> Option<(Vec<u8>, String)> {
        use base64::Engine;
        let mut all = self.offers();
        all.sort_by(|(a, x), (b, y)| (y.slots, a).cmp(&(x.slots, b)));
        all.into_iter().take(3).find_map(|(id, _)| {
            let addr = *self.found.lock().unwrap().get(&id)?;
            let mut packed = Vec::new();
            let mut whole = true;
            let got = self.link.copy_part(Some(&id), addr, source, &format!("list/{action}"), |chunk| {
                match chunk["gz"].as_str().and_then(|t| base64::engine::general_purpose::STANDARD.decode(t).ok()) {
                    Some(b) if packed.len() + b.len() <= MOST_PACKED => packed.extend(b),
                    _ => whole = false,
                }
            });
            if !whole || !matches!(got, Ok(true)) { eprintln!("lan: device {id:.8} didn't send {action} ({})", got.map_or_else(|e| e, |found| if found { "cut short" } else { "it has none" }.into())); return None; }
            let name = self.devices.lock().unwrap().1.iter().find(|d| d["id"] == id.as_str()).and_then(|d| d["name"].as_str().map(str::to_string));
            Some((packed, name.unwrap_or_else(|| "another device".into())))
        })
    }

    /// Sends a remote command (the app's RemoteCommand: key, playPause, seek, volume, cast …) to a linked device.
    pub fn command(&self, device: &str, command: Value) -> bool {
        self.send_to(device, json!({"to": device, "command": command}))
    }

    pub fn share(&self, record: &jasktv_engine::records::WireRecord) {
        // The others get it from the account server as soon.
        for id in self.near() {
            self.send_to(&id, json!({"records":[record]}));
        }
    }

    /// Tells the local app and linked devices that something shared changed. Only the type and what go in the
    /// message: never credentials or payloads. Returns how many were told.
    pub fn tell_all(&self, command: Value) -> usize {
        let Some(kind) = command["type"].as_str() else { return 0; };
        let mut clean = serde_json::Map::new();
        clean.insert("type".into(), json!(kind));
        if let Some(what) = command["what"].as_str() { clean.insert("what".into(), json!(what)); }
        let clean = Value::Object(clean);
        let mut told = 0;
        if self.link.in_app() {
            crate::lanpeer::receive(clean.clone());
            told += 1;
        }
        for device in self.linked() {
            if self.command(&device, clean.clone()) { told += 1; }
        }
        told
    }

    fn send_to(&self, device: &str, mut f: Value) -> bool {
        if !self.allowed(device) {
            return false;
        }
        let Some((me, key)) = self.link.mesh_identity() else {
            return false;
        };
        f["from"] = json!(me);
        f["at"] = json!(now());
        let Some((out, theirs)) = self.writers.lock().unwrap().get(device).cloned() else {
            return crate::far::send(&me, &key, device, f);
        };
        f["sid"] = json!(theirs);
        let line = crypto::seal(&key, "lan", "frame", &f.to_string());
        let mut o = out.lock().unwrap();
        o.write_all(line.as_bytes())
            .and_then(|_| o.write_all(b"\n"))
            .is_ok()
    }

    /// Your devices for a remote: each account device (phones, tablets, TVs; not cores or web) with whether it's
    /// linked to core over this network, and its latest presence (what it's playing, within the last 3 minutes).
    /// Which of the account's devices is at that address.
    pub(crate) fn at(&self, ip: std::net::IpAddr) -> Option<String> {
        self.found.lock().unwrap().iter().find(|(_, a)| a.ip().to_canonical() == ip).map(|(id, _)| id.clone())
    }

    pub fn devices(&self) -> Value {
        if self.link.mesh_identity().is_none() {
            return json!([]);
        }
        if !self.link.in_app() {
            self.refresh_devices(Duration::from_secs(60));
        }
        self.devices_cached()
    }

    /// The account's devices from the cached list and presence, without asking the account.
    pub(crate) fn devices_cached(&self) -> Value {
        self.devices_cached_with(false)
    }

    /// The account's devices that may record, including its home servers (kind "core"), without asking the account.
    pub(crate) fn recording_devices_cached(&self) -> Value {
        self.devices_cached_with(true)
    }

    fn devices_cached_with(&self, recording: bool) -> Value {
        let (me, _) = self.link.mesh_identity().unzip();
        if me.is_none() {
            return json!([]);
        }
        let (linked, near) = (self.linked(), self.near());
        let mut presence = self.presence.lock().unwrap().clone();
        // One that isn't on this network has said it over the account server.
        for (id, p) in crate::logins::far() {
            if !linked.contains(&id) { presence.insert(id, p); }
        }
        for (id, name, entry) in crate::relay::texts() {
            if linked.contains(&id) { continue; }
            let p = presence.entry(id).or_insert_with(|| json!({ "name": name }));
            (p["textEntry"], p["received"]) = (entry, json!(now()));
        }
        // Those away that can type for a box open here said so when it opened.
        for (id, name, reach) in crate::relay::reachable() {
            if linked.contains(&id) { continue; }
            let p = presence.entry(id).or_insert_with(|| json!({ "name": name }));
            (p["askable"], p["remoteOn"], p["received"]) = (json!(true), reach["remoteOn"].clone(), json!(now()));
        }
        // Whose remote is open on this device.
        for p in presence.values_mut().filter(|p| p["remoteOn"].is_string() && p["remoteOn"].as_str() == me.as_deref()) { p["holds"] = json!(true); }
        let who = self.link.profile();
        for p in presence.values_mut().filter(|p| p["who"].is_object()) { p["mine"] = json!(p["who"]["id"] == who.as_str()); }
        let fresh = |p: &Value| now() - p["received"].as_i64().unwrap_or(0) < 3 * 60_000;
        let usable = |kind: &str| if recording { !matches!(kind, "web" | "setup" | "unknown") } else { kind != "core" && kind != "web" };
        let mut out: Vec<Value> = self.devices.lock().unwrap().1.iter()
            .filter(|d| usable(d["kind"].as_str().unwrap_or("")))
            .filter(|d| d["id"].as_str() != me.as_deref())
            .map(|d| {
                let id = d["id"].as_str().unwrap_or("");
                json!({ "id": id, "name": d["name"], "kind": d["kind"], "lastSeen": d["lastSeen"], "near": near.iter().any(|l| l == id),
                    "platform": presence.get(id).map(|p| p["platform"].clone()),
                    "presence": presence.get(id).filter(|p| fresh(p)) })
            }).collect();
        // A device linked here but missing from the list (fetched before it joined): still offer its remote.
        let devices = self.devices.lock().unwrap();
        for id in &linked {
            if devices.1.iter().any(|d| d["id"] == *id) {
                continue;
            }
            let p = presence.get(id);
            if self.link.in_app() && p.is_none() {
                continue;
            }
            let kind = p.map(|p| p["deviceKind"].clone()).unwrap_or(json!("phone"));
            if recording && !usable(kind.as_str().unwrap_or("phone")) {
                continue;
            }
            out.push(
                json!({ "id": id, "name": p.map(|p| p["name"].clone()).unwrap_or(json!("Device")),
                "kind": kind,
                "platform": p.map(|p| p["platform"].clone()),
                "near": true, "presence": p.filter(|p| fresh(p)) }),
            );
        }
        drop(devices);
        once_each(&mut out);
        // A recording roster is by device id: a server on this same machine may share the PC's name.
        if !recording { not_itself(&mut out, &self.link.name()); }
        let rtt = self.rtt.lock().unwrap();
        for d in &mut out {
            if let Some(ms) = d["id"].as_str().and_then(|id| rtt.get(id)) {
                d["rtt"] = json!(ms);
            }
        }
        crate::device::describe(&mut out, &presence);
        Value::Array(out)
    }

    #[cfg(test)]
    pub(crate) fn test_set_devices(&self, rows: Vec<Value>) {
        self.devices.lock().unwrap().1 = rows;
    }

    pub(crate) fn describe_account(&self, mut account: Value) -> Value {
        if let Some(rows) = account["devices"].as_array_mut() {
            for d in rows.iter_mut().filter(|d| d["this"] == true) {
                d["name"] = json!(self.link.name());
                d["kind"] = json!(self.link.device_kind());
            }
            crate::device::describe(rows, &self.presence.lock().unwrap());
        }
        account
    }

    /// Whether a device that proved it holds the mesh key may link. Signed in: only while it is on the account.
    /// Without an account the key comes from pairing with a server, and changes when a paired device is revoked.
    pub(crate) fn allowed(&self, id: &str) -> bool {
        let Some((me, _)) = self.link.identity() else {
            return true;
        };
        self.roster.lock().unwrap().has(&me, id)
    }

    /// Reads who is in the account, unless that was done less than `within` ago.
    pub(crate) fn refresh_devices(&self, within: Duration) {
        {
            let mut devices = self.devices.lock().unwrap();
            if self.link.identity().is_none() {
                return;
            }
            if devices
                .0
                .is_some_and(|t| t.elapsed() < within)
            {
                return;
            }
            devices.0 = Some(Instant::now());
        }
        if let Some((client, token, me, _)) = self.link.file_access() {
            if let Ok(v) = client.me(&token) {
                let mut devices = self.devices.lock().unwrap();
                if self.link.identity().is_some_and(|(id, _)| id == me) {
                    let list = v["devices"].as_array().cloned().unwrap_or_default();
                    let ids: Vec<String> = list
                        .iter()
                        .filter_map(|d| d["id"].as_str().map(str::to_string))
                        .collect();
                    devices.1 = list;
                    drop(devices);
                    let (gone, removed, switched) = {
                        let mut roster = self.roster.lock().unwrap();
                        let before = roster.me.clone();
                        let old = roster.ids.clone();
                        let gone = roster.update(&me, ids.clone());
                        let switched = !before.is_empty() && before != me;
                        let removed: Vec<String> = if switched { Vec::new() } else { old.into_iter().filter(|id| !ids.contains(id)).collect() };
                        (gone, removed, switched)
                    };
                    if switched { crate::away::account_changed(); }
                    if !removed.is_empty() { crate::away::revoked(&removed); }
                    if gone && self.link.serves() {
                        // It knew this server's secret from the account: the devices still on it read the new one there.
                        eprintln!("jasktv-core: a device left the account; new access secret");
                        self.link.new_secret();
                    }
                }
            }
        }
    }

    pub fn run(self: Arc<Self>) {
        {
            // An app shows the list; a server only has to notice who joined or left, and asks less.
            let this = self.clone();
            let every = Duration::from_secs(if self.link.in_app() { 10 } else { 300 });
            std::thread::spawn(move || loop {
                this.refresh_devices(Duration::from_secs(60));
                // Signed in since: read the list now, not at the next turn.
                let mut slept = Duration::ZERO;
                while slept < every {
                    std::thread::sleep(Duration::from_secs(1));
                    slept += Duration::from_secs(1);
                    let me = this.link.identity().map(|(me, _)| me).unwrap_or_default();
                    if !me.is_empty() && this.roster.lock().unwrap().me != me {
                        break;
                    }
                }
            });
        }
        let mut seen = self.link.mesh_identity();
        loop {
            let now = self.link.mesh_identity();
            if now != seen {
                crate::away::account_changed();
                seen = now.clone();
            }
            if let Some((me, key)) = now {
                self.listen(&me, &key);
                for (_, (out, _)) in self.writers.lock().unwrap().drain() {
                    let _ = out.lock().unwrap().shutdown(std::net::Shutdown::Both);
                }
                self.presence.lock().unwrap().clear();
                *self.devices.lock().unwrap() = Default::default();
                set_presence(Value::Null);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn current(&self, me: &str, key: &AccountKey) -> bool {
        self.link
            .mesh_identity()
            .is_some_and(|(id, k)| id == me && k == *key)
    }

    fn listen(self: &Arc<Self>, me: &str, key: &AccountKey) {
        let Ok(listener) = TcpListener::bind("0.0.0.0:0") else {
            return;
        };
        if listener.set_nonblocking(true).is_err() {
            return;
        }
        let Ok(addr) = listener.local_addr() else {
            return;
        };
        let Ok(daemon) = mdns_sd::ServiceDaemon::new() else {
            return;
        };
        let short: String = me.chars().take(8).collect();
        let host = format!("jasktv-{short}.local.");
        let mut props: Vec<(&str, &str)> = vec![("d", me)];
        let shared = self.link.share_port();
        let http_base = if shared != 0 { Some(format!("http://{}:{shared}", crate::lan_ip())) } else { self.http_base.clone() };
        if let Some(h) = &http_base {
            props.push(("h", h.as_str()));
        }
        if let Ok(info) = mdns_sd::ServiceInfo::new(
            "_jasktv._tcp.local.",
            &format!("jaskTV-{short}"),
            &host,
            "",
            addr.port(),
            &props[..],
        ) {
            if let Err(e) = daemon.register(info.enable_addr_auto()) {
                eprintln!("lan: can't announce: {e}");
            }
        }
        let browse = self
            .link
            .in_app()
            .then(|| daemon.browse("_jasktv._tcp.local.").ok())
            .flatten();
        // A single worker copies each linked peer/source at most once a day ([Copies]), including
        // peers and playlists that appeared after startup. Keep network I/O off the listener.
        let (jobs, requests) =
            std::sync::mpsc::sync_channel::<(String, std::net::SocketAddr, String)>(16);
        if self.link.in_app() {
            let (this, me, key) = (self.clone(), me.to_string(), *key);
            std::thread::spawn(move || {
                // A whole match table per linked device and playlist (tens of MB, sealed row by row on the sender's
                // side, a TV's as readily as a PC's), so only when nobody better has it: a core that follows the
                // account's builder already takes that table's changes (see [crate::shared]), and the builder itself
                // gathers what devices matched. The wait lets that first follow finish; on embedded Android it also
                // keeps clear of the launch and of the shared table's first pass (~four minutes in).
                std::thread::sleep(Duration::from_secs(if cfg!(target_os = "android") { 420 } else { 60 }));
                let path = crate::base_dir().join("cache").join("lan-copies.json");
                let mut copies = Copies::load(&path);
                for (id, addr, source) in requests {
                    if !this.current(&me, &key) {
                        break;
                    }
                    if this.matcher.followed.load(Ordering::Relaxed)
                        || !copies.due(&id, &source, now())
                        || !this.allowed(&id)
                    {
                        continue;
                    }
                    let result = this.link.copy_from(Some(&id), addr, &source, |chunk| {
                        if this.current(&me, &key) {
                            this.matcher.import_chunk(&source, chunk, false)
                        } else {
                            0
                        }
                    });
                    copies.note(&id, &source, now(), matches!(result, Ok((true, _))));
                    copies.save(&path);
                }
            });
        }
        let mut copy_at = Instant::now();
        let mut known = HashMap::new();
        let mut retry = Instant::now();
        let begun = Instant::now();
        while self.current(me, key) && self.link.share_port() == shared {
            if let Some(rx) = &browse {
                while let Ok(event) = rx.try_recv() {
                    match event {
                        mdns_sd::ServiceEvent::ServiceResolved(info) => {
                            let Some(id) = info.get_property_val_str("d") else {
                                continue;
                            };
                            if id == me
                                || id.is_empty()
                                || (known.len() >= 128 && !known.contains_key(info.get_fullname()))
                            {
                                continue;
                            }
                            if let Some(ip) = info.get_addresses().iter().find(|ip| ip.is_ipv4()) {
                                let endpoint = (
                                    id.to_string(),
                                    std::net::SocketAddr::new(*ip, info.get_port()),
                                );
                                if known.get(info.get_fullname()) != Some(&endpoint) {
                                    self.found.lock().unwrap().insert(endpoint.0.clone(), endpoint.1);
                                    known.insert(info.get_fullname().to_string(), endpoint);
                                    retry = Instant::now();
                                }
                            }
                        }
                        mdns_sd::ServiceEvent::ServiceRemoved(_, name) => {
                            known.remove(&name);
                        }
                        _ => {}
                    }
                }
            }
            if !known.is_empty() && Instant::now() >= copy_at {
                let linked = self.near();
                copy_at =
                    Instant::now() + Duration::from_secs(if linked.is_empty() { 2 } else { 30 });
                for (id, addr) in known.values().filter(|(id, _)| linked.contains(id)) {
                    for source in self.matcher.sources() {
                        let _ = jobs.try_send((id.clone(), *addr, source));
                    }
                }
            }
            if Instant::now() >= retry {
                // One that has just joined is nothing without the others yet.
                retry = Instant::now() + Duration::from_secs(if begun.elapsed() < Duration::from_secs(60) { 2 } else { 10 });
                for (id, addr) in known.values() {
                    if self.allowed(id) && !self.writers.lock().unwrap().contains_key(id) {
                        self.connect(me, key, None, Some((id.clone(), *addr)));
                    }
                }
            }
            for _ in 0..16 {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                self.connect(me, key, Some(stream), None);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let _ = daemon.shutdown();
    }

    fn connect(
        self: &Arc<Self>,
        me: &str,
        key: &AccountKey,
        stream: Option<TcpStream>,
        dial: Option<(String, std::net::SocketAddr)>,
    ) {
        if self.unproven.fetch_add(1, Ordering::SeqCst) >= 16 {
            self.unproven.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        let (this, me, key) = (self.clone(), me.to_string(), *key);
        std::thread::spawn(move || {
            let mut proven = false;
            let stream = stream.or_else(|| {
                TcpStream::connect_timeout(&dial.as_ref()?.1, Duration::from_secs(2)).ok()
            });
            if let Some(stream) = stream {
                this.serve(stream, &me, &key, dial.map(|d| d.0), &mut proven);
            }
            if !proven {
                this.unproven.fetch_sub(1, Ordering::SeqCst);
            }
        });
    }

    fn serve(
        self: &Arc<Self>,
        stream: TcpStream,
        me: &str,
        key: &AccountKey,
        dial: Option<String>,
        proven: &mut bool,
    ) -> Option<()> {
        // Accepted sockets may inherit nonblocking mode from the listener on Windows.
        stream.set_nonblocking(false).ok()?;
        stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
        stream.set_nodelay(true).ok();
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let out = Arc::new(Mutex::new(stream.try_clone().ok()?));
        let mut reader = BufReader::with_capacity(64 * 1024, stream.try_clone().ok()?);
        let mine = random_hex(16);
        let send = |out: &Mutex<TcpStream>, theirs: &str, mut f: Value| -> bool {
            f["from"] = json!(me);
            f["at"] = json!(now());
            f["sid"] = json!(theirs);
            let line = crypto::seal(key, "lan", "frame", &f.to_string());
            let mut o = out.lock().unwrap();
            o.write_all(line.as_bytes())
                .and_then(|_| o.write_all(b"\n"))
                .is_ok()
        };
        let read = |reader: &mut BufReader<TcpStream>, max: u64| -> Option<Value> {
            let mut line = String::new();
            let n = Read::take(&mut *reader, max).read_line(&mut line).ok()?;
            if n == 0 || !line.ends_with('\n') {
                return None;
            }
            serde_json::from_str(&crypto::open(key, "lan", "frame", line.trim_end()).ok()?).ok()
        };
        // LanLink's three frames. The dialler confirms the listener's fresh nonce.
        if dial.is_some() {
            let line = crypto::seal(
                key,
                "lan",
                "frame",
                &json!({"from":me,"at":now(),"nonce":mine}).to_string(),
            );
            writeln!(out.lock().unwrap(), "{line}").ok()?;
        }
        let hello = read(&mut reader, MAX_HELLO)?;
        let device = hello["from"].as_str()?.to_string();
        let theirs = hello["nonce"].as_str()?.to_string();
        if device != me && !device.is_empty() && !self.allowed(&device) {
            // It holds the key but isn't on the list: it has just joined, and it's waiting for this to fill its Home. So the
            // list is read now, however new the last one is.
            self.refresh_devices(Duration::from_secs(3));
        }
        if device == me || device.is_empty() || theirs.is_empty() || !self.allowed(&device) {
            return None;
        }
        if let Some(expected) = &dial {
            if expected != &device
                || hello["sid"] != mine
                || !send(&out, &theirs, json!({"ping":now()}))
            {
                return None;
            }
        } else {
            if !hello["sid"].is_null() || !send(&out, &theirs, json!({"nonce":mine})) {
                return None;
            }
            let confirm = read(&mut reader, MAX_HELLO)?;
            if confirm["sid"] != mine || confirm["from"] != device {
                return None;
            }
        }
        if !self.current(me, key) {
            return None;
        }
        *proven = true;
        self.unproven.fetch_sub(1, Ordering::SeqCst);

        if let Some(bulk) = hello.get("bulk").filter(|b| dial.is_none() && !b.is_null()) {
            let (source, part) = (
                bulk["source"].as_str().unwrap_or(""),
                bulk["part"].as_str().unwrap_or(""),
            );
            stream.set_write_timeout(Some(Duration::from_secs(60))).ok();
            if part == "tmdb" && source.len() == 64 && self.matcher.has_source(source) {
                eprintln!("lan: sending TMDB matches to device {:.8}", device);
                self.matcher.export_lan(source, |chunk| {
                    if !self.current(me, key) {
                        return false;
                    }
                    let chunk = if chunk.get("done").is_some() {
                        json!({"done":true, "found":true})
                    } else {
                        chunk.clone()
                    };
                    send(&out, &theirs, json!({ "chunk": chunk }))
                });
            } else if let Some(file) = part.strip_prefix("list/").and_then(|action| crate::home::list_file(source, action)) {
                eprintln!("lan: sending {} to device {:.8}", &part[5..], device);
                let sent = send_packed(file, |piece| self.current(me, key) && send(&out, &theirs, json!({ "chunk": { "gz": piece } })));
                // Cut short, it says nothing: the other device then knows it isn't whole.
                if sent { send(&out, &theirs, json!({ "chunk": { "done": true, "found": true } })); }
            } else {
                // Channels and the film and series rows are the app's own tables: devices copy those from each other.
                send(
                    &out,
                    &theirs,
                    json!({ "chunk": { "done": true, "found": false } }),
                );
            }
            return None;
        }

        // Simultaneous dials: both ends prefer the connection opened by the lower id.
        {
            let mut writers = self.writers.lock().unwrap();
            if writers.contains_key(&device) && dial.is_some() != (me < device.as_str()) {
                return None;
            }
            crate::far::forget(&device);
            if let Some((old, _)) = writers.insert(device.clone(), (out.clone(), theirs.clone())) {
                let _ = old.lock().unwrap().shutdown(std::net::Shutdown::Both);
            }
        }
        stream.set_read_timeout(Some(Duration::from_secs(20))).ok();
        {
            let (this, device, out, theirs, me, key) = (
                self.clone(),
                device.clone(),
                out.clone(),
                theirs.clone(),
                me.to_string(),
                *key,
            );
            std::thread::spawn(move || {
                while this.current(&me, &key) && this.allowed(&device) && this.active(&device, &out)
                {
                    let mut f = this.state(&me);
                    (f["from"], f["at"], f["sid"]) = (json!(me), json!(now()), json!(theirs));
                    let line = crypto::seal(&key, "lan", "frame", &f.to_string());
                    if writeln!(out.lock().unwrap(), "{line}").is_err() {
                        break;
                    }
                    if this.link.in_app() {
                        let _wait =
                            CHANGED.wait_timeout(LOCAL.lock().unwrap(), Duration::from_secs(5));
                    } else {
                        std::thread::sleep(Duration::from_secs(5));
                    }
                }
                let _ = out.lock().unwrap().shutdown(std::net::Shutdown::Both);
            });
        }
        let mut server = false;
        while let Some(f) = read(&mut reader, MAX_FRAME) {
            if !self.current(me, key) || !self.active(&device, &out) || !self.allowed(&device) {
                break;
            }
            if f["sid"] != mine || f["from"] != device {
                continue;
            }
            if f["server"] == true && !server && self.link.in_app() {
                server = true;
                crate::logins::server_changed();
            }
            if let Some(p) = f["ping"].as_i64() {
                if !send(&out, &theirs, json!({ "pong": p })) {
                    break;
                }
            }
            if let Some(t) = f["pong"].as_i64() {
                let elapsed = now().saturating_sub(t);
                if (0..20_000).contains(&elapsed) {
                    self.rtt.lock().unwrap().insert(device.clone(), elapsed);
                }
            }
            if self.link.in_app() {
                if let Some(records) = f["records"].as_array() {
                    self.link.receive_records(key, records);
                }
            }
            self.take(me, &device, &f, false);
        }
        let mut writers = self.writers.lock().unwrap();
        if writers
            .get(&device)
            .is_some_and(|(o, _)| Arc::ptr_eq(o, &out))
        {
            writers.remove(&device);
            self.rtt.lock().unwrap().remove(&device);
            self.presence.lock().unwrap().remove(&device);
            self.offers.lock().unwrap().remove(&device);
            // Whoever waits for an answer from it goes on without.
            self.asked.lock().unwrap().retain(|_, (of, _)| *of != device);
        }
        let closed = !writers.contains_key(&device);
        drop(writers);
        if closed {
            crate::typing::gone(&device);
            crate::logins::link_closed(&device);
        }
        if server {
            crate::logins::server_changed();
        }
        let _ = stream.shutdown(std::net::Shutdown::Both);
        Some(())
    }

    /// What this device says of itself, at every heartbeat and when it changes.
    pub(crate) fn state(&self, me: &str) -> Value {
        #[cfg(test)]
        STATE_BUILDS.with(|c| c.set(c.get() + 1));
        let t = now();
        let mut f = json!({ "ping": t });
        if self.link.serves() {
            f["server"] = json!(true);
        }
        let recorder = self.core.get().and_then(|w| w.upgrade()).map(|c| crate::recordings::run::presence_recorder_fields(&c));
        if self.link.in_app() || recorder.is_some() {
            let mut p = if self.link.in_app() {
                LOCAL.lock().unwrap().clone()
            } else {
                Value::Null
            };
            if !p.is_object() {
                p = json!({ "at": t });
            }
            p["device"] = json!(me);
            p["deviceKind"] = json!(self.link.device_kind());
            p["platform"] = json!(platform_name());
            p["name"] = json!(self.link.name());
            p["who"] = self.link.who();
            if p["at"].is_null() {
                p["at"] = json!(t);
            }
            if let Some(r) = recorder.and_then(|r| r.as_object().cloned()) {
                for (k, v) in r { p[k] = v; }
            }
            f["presence"] = p;
            if self.link.in_app() {
                f["offer"] = json!(crate::home::offer());
            }
        }
        f
    }

    /// What a linked device's frame says or asks. `far`: it came over the account server (far.rs).
    pub(crate) fn take(self: &Arc<Self>, me: &str, device: &str, f: &Value, far: bool) {
        if self.link.in_app() || self.link.serves() {
            if let Ok(o) = serde_json::from_value::<Offer>(f["offer"].clone()) {
                self.offers.lock().unwrap().insert(device.to_string(), (o, Instant::now()));
            }
            if let (Some(n), Some(path)) = (f["ask"].as_u64(), f["path"].as_str()) {
                self.answer_to(device.to_string(), n, path.to_string(), f.get("body").cloned(), far);
            }
            if let Some(n) = f["answer"].as_u64() {
                if let Some((_, to)) = self.asked.lock().unwrap().get(&n).filter(|(of, _)| *of == device) {
                    let _ = to.send(f.clone());
                }
            }
        }
        if f["presence"]["device"] == device {
            let mut p = f["presence"].clone();
            // Its app is in front ("remote": it takes a remote's keys), or a player is open there.
            if p["remote"] == true || p["item"].is_object() || p["title"].is_string() {
                if far { crate::skips::note_away(); } else { crate::skips::note_device(); }
            }
            p["received"] = json!(now());
            if let Some(heard) = self.heard.get() {
                heard(device, &p);
                if far { crate::logins::is_far(device); }
            }
            self.presence.lock().unwrap().insert(device.to_string(), p.clone());
            // After it is kept: the app is told to look again.
            if self.link.in_app() { crate::typing::heard(me, device, &p); }
        }
        if self.link.in_app() && f["to"] == me && f["command"]["type"].is_string() {
            // Keep the sender device id on the command so a phone receiving an
            // "openRemote" request knows which device to point its remote at.
            let mut command = f["command"].clone();
            command["from"] = f["from"].clone();
            match command["type"].as_str() {
                Some("askText") => { crate::typing::asked(device, &command); }
                Some("text") if !crate::typing::fits(&command["text"]) => {}
                _ => receive(command),
            }
        }
    }

    /// A device linked over the account server hasn't been heard from for a while.
    pub(crate) fn far_gone(&self, device: &str, server: bool) {
        self.presence.lock().unwrap().remove(device);
        self.offers.lock().unwrap().remove(device);
        self.asked.lock().unwrap().retain(|_, (of, _)| of != device);
        crate::typing::gone(device);
        if server { crate::logins::server_changed(); }
    }

    fn active(&self, device: &str, out: &Arc<Mutex<TcpStream>>) -> bool {
        self.writers
            .lock()
            .unwrap()
            .get(device)
            .is_some_and(|(o, _)| Arc::ptr_eq(o, out))
    }
}

/// A list bigger than this, packed, isn't taken from another device.
const MOST_PACKED: usize = 200 << 20;

/// Sends a file packed (gzip), in pieces; false when one couldn't be sent or the file not read.
fn send_packed(file: std::path::PathBuf, send: impl FnMut(String) -> bool) -> bool {
    struct Pieces<F> { held: Vec<u8>, send: F }
    impl<F: FnMut(String) -> bool> Pieces<F> {
        fn give(&mut self) -> std::io::Result<()> {
            use base64::Engine;
            if self.held.is_empty() { return Ok(()); }
            let text = base64::engine::general_purpose::STANDARD.encode(&self.held);
            self.held.clear();
            if (self.send)(text) { Ok(()) } else { Err(std::io::ErrorKind::BrokenPipe.into()) }
        }
    }
    impl<F: FnMut(String) -> bool> Write for Pieces<F> {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.held.extend_from_slice(b);
            if self.held.len() >= 1 << 20 { self.give()?; }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let Ok(mut file) = std::fs::File::open(file) else { return false };
    let mut packer = flate2::write::GzEncoder::new(Pieces { held: Vec::with_capacity(1 << 20), send }, flate2::Compression::fast());
    std::io::copy(&mut file, &mut packer).is_ok() && packer.finish().is_ok_and(|mut p| p.give().is_ok())
}

#[test]
fn a_packed_list_comes_out_as_it_went_in() {
    use base64::Engine;
    let path = std::env::temp_dir().join(format!("jasktv-packed-{}", random_hex(6)));
    let text: String = (0..200_000).map(|i| format!("{{\"stream_id\":{},\"name\":\"Film {}\"}},", i, i * 7919 % 100_003)).collect();
    std::fs::write(&path, &text).unwrap();
    let mut packed = Vec::new();
    assert!(send_packed(path.clone(), |t| { packed.extend(base64::engine::general_purpose::STANDARD.decode(t).unwrap()); true }));
    let mut back = String::new();
    flate2::read::GzDecoder::new(&packed[..]).read_to_string(&mut back).unwrap();
    assert!(back == text && packed.len() < text.len() / 2);
    let mut n = 0;
    assert!(!send_packed(path.clone(), |_| { n += 1; false }), "a connection that broke isn't a whole list");
    assert_eq!(n, 1);
    let _ = std::fs::remove_file(path);
}

/// How much of an answer goes out at once.
const PIECE: usize = 64 * 1024;

/// `text` in pieces of at most `most` bytes, and whether each is the last. There is always one.
fn pieces(mut text: &str, most: usize) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    while text.len() > most {
        let at = (1..=most).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(text.len());
        out.push((&text[..at], false));
        text = &text[at..];
    }
    out.push((text, true));
    out
}

/// This device's own earlier registration (it was installed anew) isn't another device: one that is away under the same name.
fn not_itself(rows: &mut Vec<Value>, own: &str) {
    let name = |n: &str| crate::device::clean(n).unwrap_or_default().to_lowercase();
    let own = name(own);
    rows.retain(|d| d["near"] == true || own.is_empty() || name(d["name"].as_str().unwrap_or("")) != own);
}

/// Every sign-in adds a device to the account, and the one before it stays until it is signed out. Of those away, one that
/// has the name of a newer one, or none at all, is such a leftover: nothing can be done with it here. Account & devices has all.
fn once_each(rows: &mut Vec<Value>) {
    let name = |d: &Value| d["name"].as_str().and_then(crate::device::clean).unwrap_or_default().to_lowercase();
    let newest = |d: &Value| (d["near"] == true, d["lastSeen"].as_i64().unwrap_or(0));
    let all = rows.clone();
    rows.retain(|d| d["near"] == true || !name(d).is_empty() && d["kind"].as_str().is_some_and(|k| k != "unknown")
        && !all.iter().any(|o| o["id"] != d["id"] && name(o) == name(d) && newest(o) > newest(d)));
}

#[cfg(test)]
mod pieces_tests {
    #[test]
    fn an_answer_comes_together_again() {
        for text in ["", "a", "abcd", "abcde", "zażółć gęślą jaźń ⚽⚽", "0123456789abcdef"] {
            let p = super::pieces(text, 4);
            assert_eq!(p.iter().map(|(t, _)| *t).collect::<String>(), text);
            assert!(p.iter().all(|(t, _)| t.len() <= 4));
            assert_eq!(p.iter().filter(|(_, last)| *last).count(), 1);
            assert!(p.last().unwrap().1);
        }
    }
}

#[cfg(test)]
mod copies_tests {
    use super::{Copies, Roster};

    #[test]
    fn only_devices_last_seen_on_the_account_link() {
        let path = std::env::temp_dir().join(format!("jasktv-roster-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let ids = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut r = Roster::load(path.clone());
        assert!(!r.has("me", "tv") && !r.has("", ""), "no list yet: nobody");
        assert!(!r.update("me", ids(&["me", "tv", "phone"])), "the first list removes nobody");
        assert!(!r.update("me", ids(&["phone", "me", "tv", "tablet"])), "joining isn't leaving");
        let mut r = Roster::load(path.clone());
        assert!(r.has("me", "tv"), "kept for a start with no internet");
        assert!(!r.has("me-again", "tv"), "another sign-in's list doesn't count");
        assert!(r.update("me", ids(&["me", "phone", "tablet"])), "the TV left");
        assert!(!r.has("me", "tv"));
        assert!(!r.update("me-again", ids(&["me-again"])), "a new sign-in isn't devices leaving");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_table_is_copied_once_a_day_across_launches() {
        let path = std::env::temp_dir().join(format!("jasktv-copies-{}.json", std::process::id()));
        let (day, now) = (Copies::EVERY, 1_800_000_000_000);
        let mut c = Copies::load(&path);
        assert!(c.due("tv", "list", now), "never copied");
        c.note("tv", "list", now, true);
        c.note("phone", "list", now, false);
        c.save(&path);
        let c = Copies::load(&path);
        assert!(!c.due("tv", "list", now + day - 1), "the next launch leaves the TV alone");
        assert!(c.due("tv", "list", now + day));
        assert!(c.due("tv", "other", now), "each playlist on its own");
        assert!(!c.due("phone", "list", now + 60_000), "nothing to give: not asked again at once");
        assert!(c.due("phone", "list", now + Copies::RETRY));
        assert!(c.due("tv", "list", now - 2 * day), "a clock put back doesn't lock it out");
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod once_each_tests {
    use super::*;

    #[test]
    fn a_device_doesnt_list_its_own_earlier_self() {
        let mut rows = vec![json!({ "id": "old", "name": "Sam's phone", "near": false }), json!({ "id": "twin", "name": "Sam's phone", "near": true }), json!({ "id": "pc", "name": "DESKTOP", "near": false }), json!({ "id": "x", "name": null, "near": false })];
        super::not_itself(&mut rows, "Sam's Phone");
        assert_eq!(rows.iter().map(|d| d["id"].as_str().unwrap()).collect::<Vec<_>>(), ["twin", "pc", "x"]);
    }

    #[test]
    fn a_phone_that_signed_in_again_is_there_once() {
        let d = |id: &str, name: &str, kind: &str, seen: i64, near: bool| json!({ "id": id, "name": name, "kind": kind, "lastSeen": seen, "near": near });
        let left = |mut rows: Vec<Value>| { once_each(&mut rows); rows.iter().map(|d| d["id"].as_str().unwrap().to_string()).collect::<Vec<_>>() };
        assert_eq!(left(vec![d("old", "Jo's S25", "phone", 1, false), d("new", "Jo's S25", "phone", 2, false), d("?", "zedTV on this machine", "phone", 3, false), d("??", "Device", "phone", 3, false), d("tv", "TV", "tv", 1, false)]), ["new", "tv"]);
        assert_eq!(left(vec![d("a", "Phone", "phone", 1, true), d("b", "Phone", "phone", 9, false), d("c", "Phone", "phone", 2, true)]), ["a", "c"], "two that are here are two");
    }
}

#[cfg(test)]
mod tell_tests {
    use super::*;

    #[test]
    fn a_signal_to_linked_devices_is_sealed_and_carries_no_secret() {
        let dir = std::env::temp_dir().join(format!("jasktv-tell-{}-{}", std::process::id(), now()));
        std::fs::create_dir_all(&dir).unwrap();
        let key: AccountKey = [9u8; 32];
        let saved = json!({ "access_secret": "test-secret", "device_id": "me-test", "record_rev": 0, "paired_mesh_key": crypto::key_to_text(&key), "tag": "tagtag12" });
        std::fs::write(dir.join("state.json"), saved.to_string()).unwrap();
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider, false).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let writer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut writers = HashMap::new();
        writers.insert("tv-1".to_string(), (Arc::new(Mutex::new(writer)), "srv".to_string()));
        let lan = LanPeer {
            link: link.clone(),
            core: OnceLock::new(),
            matcher,
            unproven: AtomicUsize::new(0),
            rtt: Mutex::new(HashMap::new()),
            http_base: None,
            discovered: Mutex::new(HashMap::new()),
            found: Mutex::new(HashMap::new()),
            writers: Mutex::new(writers),
            presence: Mutex::new(HashMap::new()),
            offers: Mutex::new(HashMap::new()),
            asked: Mutex::new(HashMap::new()),
            questions: AtomicU64::new(1),
            answer: OnceLock::new(),
            answering: AtomicUsize::new(0),
            heard: OnceLock::new(),
            devices: Mutex::new((None, Vec::new())),
            roster: Mutex::new(Roster::load(dir.join("roster.json"))),
        };
        assert_eq!(lan.tell_all(json!({ "what": "addons", "key": "x" })), 0, "no type, nothing sent");
        assert_eq!(lan.tell_all(json!({ "type": "settingsChanged", "what": "addons", "key": "tv-secret", "password": "payload-value" })), 1);
        let mut line = String::new();
        BufReader::new(peer).read_line(&mut line).unwrap();
        assert!(!line.contains("settingsChanged") && !line.contains("secret") && !line.contains("payload-value"), "sealed on the wire: {line}");
        let opened = crypto::open(&key, "lan", "frame", line.trim_end()).expect("sealed with the mesh key");
        let f: Value = serde_json::from_str(&opened).unwrap();
        assert_eq!(f["to"].as_str(), Some("tv-1"));
        assert_eq!(f["command"], json!({ "type": "settingsChanged", "what": "addons" }));
        assert!(!opened.contains("tv-secret") && !opened.contains("payload-value"));
        drop(lan);
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod presence_wake_tests {
    use super::*;

    /// A position tick changes nothing logins reads, so it wakes neither logins thread; a real change does.
    #[test]
    fn a_playback_tick_wakes_no_logins_work_but_a_real_change_does() {
        let base = json!({
            "title": "Dune", "detail": "", "kind": "movie", "playing": true,
            "item": { "kind": "movie", "playlist": "p", "id": "1", "title": "Dune", "positionMs": 1000, "durationMs": 9000 },
            "positionMs": 1000, "durationMs": 9000, "at": 1
        });
        set_presence(base.clone());
        let start = logins_news_count();
        for i in 2..8 {
            let mut tick = base.clone();
            tick["positionMs"] = json!(i * 1000);
            tick["item"]["positionMs"] = json!(i * 1000);
            tick["at"] = json!(i);
            set_presence(tick);
        }
        assert_eq!(logins_news_count(), start, "a position tick woke the logins loops");
        let mut paused = base.clone();
        paused["playing"] = json!(false);
        set_presence(paused);
        assert_eq!(logins_news_count(), start + 1, "a pause wakes them");
        let pane = json!({
            "title": "Dune", "playing": true,
            "item": { "kind": "movie", "playlist": "p", "id": "1", "title": "Dune", "positionMs": 1, "durationMs": 9000 },
            "panes": [{ "id": "a", "mediaKey": "movie|p|1", "playing": true, "positionMs": 1 }]
        });
        set_presence(pane.clone());
        let after_pane = logins_news_count();
        let mut moved = pane.clone();
        moved["panes"][0]["positionMs"] = json!(5000);
        set_presence(moved);
        assert_eq!(logins_news_count(), after_pane, "a pane's position tick woke them");
        let mut stopped = pane.clone();
        stopped["panes"][0]["playing"] = json!(false);
        set_presence(stopped);
        assert_eq!(logins_news_count(), after_pane + 1, "a pane pause wakes them");
        set_presence(Value::Null);
    }
}
