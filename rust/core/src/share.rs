//! An app on a computer is the home server of the account's other devices: it listens on the home network too, and its
//! record in the account says where (link.rs), so a TV or phone finds it as it finds any server. They get what a server
//! gives, with the secret from that record; the app itself goes on using its own address on this machine.
//!
//! Its pages aren't there: an app has all of that in its Settings (api/manage.rs). Nor is signing it in or out.

use crate::link::Link;
use crate::Core;
use serde_json::{json, Value};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::net::IpAddr;
use std::time::{Duration, Instant};
use tiny_http::{Request, Server};

static WANTED: Mutex<bool> = Mutex::new(false);
static CHANGED: Condvar = Condvar::new();

/// Whether other devices may use this app as their server. The app says so before it starts core, and when it changes.
pub fn share(on: bool) {
    *WANTED.lock().unwrap() = on;
    CHANGED.notify_all();
}

pub(crate) fn wanted() -> bool {
    !cfg!(target_os = "android") && *WANTED.lock().unwrap()
}

/// The port every server has, or the next one free.
pub(crate) fn open() -> Option<(Server, u16)> {
    (7000..7010).chain([0]).find_map(|port| {
        let server = Server::http(("0.0.0.0", port)).ok()?;
        let port = server.server_addr().to_ip()?.port();
        Some((server, port))
    })
}

/// What someone on the network may not ask an app for, whoever they are.
pub(crate) fn refused(path: &str) -> bool {
    matches!(path.trim_start_matches('/').split('/').next(), Some("" | "account" | "admin" | "open"))
}

/// Listens for as long as it's wanted. `first`: opened before the rest of core started.
pub(crate) fn run(link: Arc<Link>, mut first: Option<(Server, u16)>, give: impl Fn(Request)) {
    loop {
        {
            let mut on = WANTED.lock().unwrap();
            while !*on { on = CHANGED.wait(on).unwrap(); }
        }
        let Some((server, port)) = first.take().or_else(open) else {
            std::thread::sleep(Duration::from_secs(30));
            continue;
        };
        eprintln!("share: the account's other devices can use this one, on port {port}");
        link.set_share_port(port);
        while wanted() {
            match server.recv_timeout(Duration::from_secs(2)) {
                Ok(Some(request)) => give(request),
                Ok(None) => {}
                Err(e) => { eprintln!("share: {e}"); break }
            }
        }
        link.set_share_port(0);
    }
}

/// Answers on their way to other devices now: a film is one for as long as it plays.
static SERVING: Mutex<Streams> = Mutex::new(Streams { open: Vec::new(), ended: Vec::new() });
/// A player asks for a film in parts, and rests between them when it has enough.
const BETWEEN: Duration = Duration::from_secs(15);

/// Who is being sent something to play, by address.
struct Streams { open: Vec<IpAddr>, ended: Vec<(IpAddr, Instant)> }

impl Streams {
    fn end(&mut self, who: IpAddr, now: Instant) {
        if let Some(n) = self.open.iter().position(|w| *w == who) { self.open.swap_remove(n); }
        self.ended.retain(|(w, at)| *w != who && now.duration_since(*at) < BETWEEN);
        self.ended.push((who, now));
    }

    fn who(&self, now: Instant) -> Vec<IpAddr> {
        let mut all: Vec<IpAddr> = self.open.iter().copied().chain(self.ended.iter().filter(|(_, at)| now.duration_since(*at) < BETWEEN).map(|(w, _)| *w)).collect();
        all.sort();
        all.dedup();
        all
    }
}

pub(crate) struct Serving(IpAddr);
impl Serving {
    pub(crate) fn new(who: Option<IpAddr>) -> Self {
        let who = who.unwrap_or(IpAddr::from([0, 0, 0, 0]));
        SERVING.lock().unwrap().open.push(who);
        Serving(who)
    }
}
impl Drop for Serving { fn drop(&mut self) { SERVING.lock().unwrap().end(self.0, Instant::now()); } }

static CORE: OnceLock<Weak<Core>> = OnceLock::new();

pub(crate) fn known(core: &Arc<Core>) {
    let _ = CORE.set(Arc::downgrade(core));
}

/// The core this process runs, for what is called without one.
pub(crate) fn core() -> Option<Arc<Core>> { CORE.get()?.upgrade() }

/// How things stand, for the app's icon by the clock: read from memory, as it's asked for all day.
pub fn glance() -> Option<Value> {
    let core = CORE.get()?.upgrade()?;
    let media = core.media.as_ref().map(|m| m.status()).unwrap_or_default();
    let lists = core.provider.status();
    let lists = lists.as_object();
    let playing: Vec<Value> = core.lan.devices().as_array().into_iter().flatten()
        .filter(|d| d["near"] == true && d["presence"]["title"].is_string())
        .map(|d| json!({ "title": d["presence"]["title"], "on": d["name"] })).collect();
    // Whoever isn't one of the account's own is a browser, or a TV that was sent something.
    let near = core.lan.devices();
    let streaming: Vec<Value> = { let to = SERVING.lock().unwrap().who(Instant::now()); to }.into_iter().map(|ip| {
        let d = core.lan.at(ip).and_then(|id| near.as_array()?.iter().find(|d| d["id"] == id.as_str()));
        json!({ "on": d.map_or("Another device".into(), |d| d["name"].clone()), "title": d.map(|d| d["presence"]["title"].clone()) })
    }).collect();
    Some(json!({
        "streaming": streaming,
        "account": matches!(core.link.status(), crate::link::Status::SignedIn { .. }), "shared": core.link.in_app() && core.link.serves(),
        "devices": crate::api::manage::near(&core), "playing": playing, "files": media["files"], "titles": core.media.as_ref().map(|m| m.library_counts()),
        "serving": SERVING.lock().unwrap().open.len(),
        "looking": if media["scanning"] == true { media["progress"].clone() } else { Value::Null },
        "fetched": lists.and_then(|l| l.values().filter_map(|v| v["fetched_at"].as_i64()).max()),
        "failed": lists.is_some_and(|l| l.values().any(|v| v["last_error"].is_string())),
    }))
}

/// One of the things the icon's menu does: "scan" or "refresh-lists".
pub fn act(what: &str) {
    if let Some(core) = CORE.get().and_then(Weak::upgrade) {
        if let Err(e) = core.admin_action(&[what], &Default::default()) { eprintln!("share: {what}: {e}"); }
    }
}

#[cfg(test)]
mod streams_tests {
    use super::*;

    #[test]
    fn a_player_resting_between_two_parts_is_still_being_sent_to() {
        let (tv, phone, t) = (IpAddr::from([192, 168, 1, 2]), IpAddr::from([192, 168, 1, 3]), Instant::now());
        let mut s = Streams { open: vec![tv, tv, phone], ended: vec![] };
        s.end(tv, t);
        assert_eq!(s.who(t), [tv, phone], "one of its two is open");
        s.end(tv, t);
        assert_eq!((s.who(t + BETWEEN / 2), s.who(t + BETWEEN)), (vec![tv, phone], vec![phone]));
    }
}
