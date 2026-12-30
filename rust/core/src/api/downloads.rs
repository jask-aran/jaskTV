//! /api/downloads: what is downloaded, waits or failed, on this device, on its media server and on the account's other
//! devices, and what can be done about it. The list itself is the library's (library.rs); this puts them side by side.
//!
//!  - GET  /api/downloads: the places, each with its folder, room and rows; and where the Download button sends one (`to`)
//!  - GET  /api/downloads?own=1: this device's alone, as the others ask for it
//!  - POST /api/downloads/set {to, mobile, dir}: what was chosen. `at=server`: the server's folder
//!  - POST /api/downloads/<id>/<pause|resume|first|remove|retry|send|stop-sending>, `at=server` for one of the server's
//!  - POST /api/save and /api/save-batch with `to: "server"`: the server fetches it (`save_there`)
use crate::library::{Item, Library, ServerPlace};
use crate::messages;
use crate::Core;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Rows of one place, at most: the rest is counted.
const ROWS: usize = 300;

type Answer = (u16, Value);
type Query = HashMap<String, String>;

/// Folders a device without a folder picker can keep downloads in, by name: a phone's own storage and its card.
static STORAGES: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

/// The app says which there are, at its start. An empty path is zedTV's own folder, where they go when nothing was chosen.
pub fn set_storages(all: Vec<(String, String)>) {
    *STORAGES.lock().unwrap() = all.into_iter().map(|(name, path)| (name, PathBuf::from(path))).collect();
}

pub(super) fn answer(core: &Core, parts: &[&str], query: &Query, body: Option<&[u8]>) -> Answer {
    let v: Option<Value> = body.and_then(|b| serde_json::from_slice(b).ok());
    let there = core.link.in_app() && query.get("at").is_some_and(|a| a == "server");
    match (parts, v) {
        ([], None) if query.contains_key("own") => (200, here(core)),
        ([], None) => (200, everywhere(core)),
        (_, None) => (400, messages::value(messages::API_EXPECTED_BODY, "expected a body")),
        (_, Some(v)) if there => {
            let known = matches!(parts, ["set"] | [_, "pause" | "resume" | "first" | "remove" | "retry"]);
            if !known || parts.iter().any(|p| !p.bytes().all(|b| b.is_ascii_alphanumeric())) { return (404, messages::value(messages::API_NOT_FOUND, "not found")); }
            let done = ask(core, &format!("/api/downloads/{}", parts.join("/")), Some(&v), Duration::from_secs(20));
            // Its list is an old one now.
            forget("server");
            told(done)
        }
        (["set"], Some(v)) => told(set(core, &v)),
        ([id, what], Some(v)) => {
            let Some(l) = &core.library else { return (404, messages::value(messages::DOWNLOADS_NONE, "This device has no downloads.")) };
            told(act(core, l, id, what, &v))
        }
        _ => (404, messages::value(messages::API_NOT_FOUND, "not found")),
    }
}

/// What went wrong is said in the answer: a refusal's own words don't reach the page.
fn told(r: Result<Value, String>) -> Answer {
    (200, r.unwrap_or_else(|e| json!({ "error": e })))
}

fn act(core: &Core, l: &Arc<Library>, id: &str, what: &str, v: &Value) -> Result<Value, String> {
    let done = match what {
        "pause" => l.pause(id),
        "resume" => l.resume(id),
        "first" => l.first(id),
        "retry" => l.retry(id),
        "stop-sending" => l.stop_sending(id),
        "send" => return l.send(id, v["move"] == true).map(|()| json!({ "ok": true })),
        "remove" => {
            let done = l.remove(id);
            if done { changed(core); } else if l.rows(usize::MAX).0.iter().any(|i| i["id"] == id) { return Err("Its file couldn’t be deleted. Something may be using it.".into()); }
            done
        }
        _ => false,
    };
    if done { Ok(json!({ "ok": true })) } else { Err("That isn’t possible any more: the list has changed.".into()) }
}

/// A download went: it isn't one of your files either.
pub(super) fn changed(core: &Core) {
    let Some(core) = core.api.core() else { return };
    std::thread::spawn(move || { core.keep_downloads(); core.api.warm_library(); });
}

fn set(core: &Core, v: &Value) -> Result<Value, String> {
    let l = core.library.as_ref().ok_or("This device has no downloads.")?;
    let dir = match v["dir"].as_str().map(str::trim) {
        Some("") => Some(String::new()),
        Some(dir) => {
            // Android gives an app no other folders than its own.
            if cfg!(target_os = "android") && !STORAGES.lock().unwrap().iter().any(|(_, p)| p == Path::new(dir)) { return Err("zedTV can’t use that folder.".into()); }
            Library::usable(Path::new(dir))?;
            Some(dir.to_string())
        }
        None => None,
    };
    l.choose(|c| {
        if let Some(to @ ("here" | "server")) = v["to"].as_str() { c.to = to.into(); }
        if let Some(on) = v["mobile"].as_bool() { c.mobile = on; }
        if let Some(dir) = dir { c.dir = dir; }
    });
    Ok(json!({ "ok": true }))
}

/// This device's own, as it shows them and as the others get them.
pub(crate) fn here(core: &Core) -> Value {
    let name = crate::jobs::known_as(&core.link.name()).to_string();
    let Some(l) = &core.library else { return json!({ "name": name, "kind": core.link.device_kind(), "items": [] }) };
    look(l);
    let (mut items, more) = l.rows(ROWS);
    // A finished one plays as any file of your own.
    for i in items.iter_mut().filter(|i| i["state"] == "done" && i["missing"].is_null()) {
        if let Some(id) = i["path"].as_str().map(crate::media::id_for) { i["play"] = json!(format!("own:{id}")); }
    }
    json!({ "name": name, "kind": core.link.device_kind(), "folder": l.folder().display().to_string(), "own_folder": l.choices().dir.is_empty(),
        "used": l.used(), "free": l.free(), "items": items, "more": more })
}

/// Now and then, whether the finished files are still where they were put.
fn look(l: &Arc<Library>) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if last.is_some_and(|at| at.elapsed() < Duration::from_secs(30)) { return; }
    *last = Some(Instant::now());
    let l = l.clone();
    // A folder on a sleeping drive takes a while to answer.
    std::thread::spawn(move || l.look_for_files());
}

fn everywhere(core: &Core) -> Value {
    let mut mine = here(core);
    (mine["id"], mine["here"]) = (json!("here"), json!(true));
    let storages = STORAGES.lock().unwrap().iter().map(|(name, path)| json!({ "name": name, "path": path.to_string_lossy() })).collect::<Vec<_>>();
    // One that was chosen and isn't there any more leaves the way back to the others.
    if storages.len() > 1 || !storages.is_empty() && mine["own_folder"] == false { mine["storages"] = json!(storages); }
    let mut places = vec![mine];
    let server = server_name(core);
    if let Some(name) = &server {
        let every = |seen: Option<&Value>| if seen.is_some_and(busy) { Duration::from_secs(2) } else { Duration::from_secs(15) };
        let seen = seen(core, "server", every, |core| ask(core, "/api/downloads?own=1", None, Duration::from_secs(8)).ok());
        let mut place = match seen { Some(Some(v)) => v, Some(None) => json!({ "away": true, "items": [] }), None => json!({ "asking": true, "items": [] }) };
        (place["id"], place["name"]) = (json!("server"), json!(name));
        places.push(place);
    }
    if core.link.in_app() {
        for d in core.lan.devices().as_array().into_iter().flatten().filter(|d| d["near"] == true) {
            let (Some(id), Some(name)) = (d["id"].as_str(), d["name"].as_str()) else { continue };
            if server.as_deref() == Some(crate::jobs::known_as(name)) { continue; }
            let device = id.to_string();
            let got = seen(core, id, |_| Duration::from_secs(10), move |core| serde_json::from_slice(&core.lan.ask(&device, "/api/downloads?own=1", Duration::from_secs(5))?.body).ok());
            // One with nothing, or an older version that doesn't say, isn't in the list.
            let Some(Some(mut v)) = got.filter(|v| v.as_ref().is_some_and(|v| v["items"].as_array().is_some_and(|i| !i.is_empty()))) else { continue };
            (v["id"], v["name"], v["other"]) = (json!(id), json!(name), json!(true));
            places.push(v);
        }
    }
    let chosen = core.library.as_ref().map(|l| l.choices()).unwrap_or_default();
    // Nobody has chosen: a TV has little room, and is the one that is switched off.
    let to = match chosen.to.as_str() { _ if server.is_none() => "here", "here" => "here", "server" => "server", _ if core.link.device_kind() == "tv" => "server", _ => "here" };
    json!({ "places": places, "to": to, "mobile": chosen.mobile, "server": server, "torrents_here": core.search.can_play() })
}

fn busy(place: &Value) -> bool {
    place["items"].as_array().into_iter().flatten().any(|i| matches!(i["state"].as_str(), Some("running" | "incoming" | "queued")))
}

// ---- what the others said ------------------------------------------------------------------------------------------

struct Seen { at: Option<Instant>, asking: bool, said: Option<Option<Value>> }
static SEEN: Mutex<Option<HashMap<String, Seen>>> = Mutex::new(None);

/// What `who` last said, without waiting for it; asked again beside this when that is older than `every`. None: it hasn't
/// been asked yet. Some(None): it didn't answer.
fn seen(core: &Core, who: &str, every: impl Fn(Option<&Value>) -> Duration, how: impl FnOnce(&Core) -> Option<Value> + Send + 'static) -> Option<Option<Value>> {
    let mut all = SEEN.lock().unwrap();
    let s = all.get_or_insert_with(HashMap::new).entry(who.to_string()).or_insert(Seen { at: None, asking: false, said: None });
    let old = s.at.is_none_or(|at| at.elapsed() >= every(s.said.as_ref().and_then(Option::as_ref)));
    if let (true, false, Some(core)) = (old, s.asking, core.api.core()) {
        s.asking = true;
        let who = who.to_string();
        std::thread::spawn(move || {
            let said = how(&core);
            if let Some(s) = SEEN.lock().unwrap().as_mut().and_then(|all| all.get_mut(&who)) { *s = Seen { at: Some(Instant::now()), asking: false, said: Some(said) }; }
        });
    }
    s.said.clone()
}

/// Asks `who` again the next time.
fn forget(who: &str) {
    if let Some(s) = SEEN.lock().unwrap().as_mut().and_then(|all| all.get_mut(who)) { s.at = None; }
}

// ---- the media server ----------------------------------------------------------------------------------------------

/// Its addresses, nearest first, and this device's id and name.
pub(crate) fn servers(core: &Core) -> (Vec<ServerPlace>, (String, String)) {
    let me = (core.link.identity().map(|(id, _)| id).unwrap_or_default(), crate::jobs::known_as(&core.link.name()).to_string());
    if !core.link.in_app() { return (Vec::new(), me); }
    let mut all: Vec<_> = core.link.server_records().into_iter().filter(|r| !r.helper && !r.secret.is_empty()).collect();
    all.sort_by(|a, b| (&a.name, &a.secret).cmp(&(&b.name, &b.secret)));
    // One of them: a copy sent in parts has to go on where it began.
    let places = all.into_iter().take(1).flat_map(|r| {
        let name = crate::jobs::known_as(&r.name).to_string();
        r.near.into_iter().chain(r.far).map(move |base| ServerPlace { base, secret: r.secret.clone(), name: name.clone() })
    }).collect();
    (places, me)
}

fn server_name(core: &Core) -> Option<String> {
    servers(core).0.first().map(|p| p.name.clone())
}

/// Asks the media server, at the first of its addresses that answers. What it says when it can't comes back in words.
fn ask(core: &Core, path: &str, body: Option<&Value>, within: Duration) -> Result<Value, String> {
    static AGENT: std::sync::LazyLock<ureq::Agent> = std::sync::LazyLock::new(|| ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(3)).build());
    // The address that answered last is asked first: away from home the near ones only cost time.
    static LAST: Mutex<String> = Mutex::new(String::new());
    let mut places = servers(core).0;
    let Some(name) = places.first().map(|p| p.name.clone()) else { return Err("There is no media server on this account.".into()) };
    let last = LAST.lock().unwrap().clone();
    places.sort_by_key(|p| p.base != last);
    for p in places {
        let url = format!("{}{path}", p.base);
        let r = if body.is_some() { AGENT.post(&url).set("Content-Type", "application/json") } else { AGENT.get(&url) }.timeout(within).set("Authorization", &format!("Bearer {}", p.secret));
        match match body { Some(v) => r.send_string(&v.to_string()), None => r.call() } {
            Ok(r) => {
                *LAST.lock().unwrap() = p.base;
                return r.into_string().ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or_else(|| format!("{name}’s answer broke off."));
            }
            Err(ureq::Error::Status(404, _)) => return Err(format!("{name} has an older version of zedTV. Update it first.")),
            Err(ureq::Error::Status(401 | 403, _)) => {}
            Err(ureq::Error::Status(_, r)) => {
                let v: Value = r.into_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
                return Err(v["error"].as_str().map_or_else(|| format!("{name} couldn’t do that."), Into::into));
            }
            // It may have heard it: not asked twice.
            Err(ureq::Error::Transport(t)) if !matches!(t.kind(), ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns) => return Err(format!("{name} didn’t answer in time.")),
            Err(_) => {}
        }
    }
    Err(format!("{name} can’t be reached."))
}

/// Whether a save is one for the media server to fetch.
pub(super) fn for_the_server(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|v| v["to"] == "server")
}

/// POST /api/save or /api/save-batch, for the server. A copy that is here is sent there instead.
pub(super) fn save_there(core: &Core, what: &str, body: Option<&[u8]>) -> Answer {
    let mut v: Value = body.and_then(|b| serde_json::from_slice(b).ok()).unwrap_or_default();
    if let Some(o) = v.as_object_mut() { o.remove("to"); }
    // A server itself, or a page in a browser: its own library is the server's.
    if !core.link.in_app() { return (200, messages::value(messages::DOWNLOADS_SERVER_ONLY, "This is the media server.")); }
    if let Some(id) = v["key"].as_str().and_then(|k| k.strip_prefix("own:")) {
        if let Some(path) = core.media.as_ref().and_then(|m| m.file(id)) {
            let l = core.library.as_ref();
            return match l.and_then(|l| Some((l, l.at(&path)?))) {
                Some((l, item)) => match l.send(&item, false) { Ok(()) => (200, json!({ "ok": true, "id": item, "sent": true })), Err(e) => (200, json!({ "error": e })) },
                None => (200, messages::value(messages::DOWNLOADS_SEND_DOWNLOADED_ONLY, "Only what zedTV downloaded can be sent to the server.")),
            };
        }
        if !id.starts_with("jf-") { return (200, messages::value(messages::DOWNLOADS_ON_SERVER, "It’s on the server already.")); }
    }
    let done = ask(core, &format!("/api/{what}"), Some(&v), Duration::from_secs(if what == "save" { 40 } else { 120 }));
    forget("server");
    match done { Ok(v) => (200, v), Err(e) => (200, json!({ "error": e })) }
}

/// Where the library fetches one from now (library.rs, `address`).
pub(crate) fn address(core: &Core, item: &Item) -> Option<(String, Option<String>)> {
    let ix = core.api.index();
    core.api.fetched_from(core, ix.as_deref(), item.source_key.as_deref()?).ok()
}

/// Whose a file of your own is: this device's, or its media server's.
pub(super) struct Whose<'a> { core: &'a Core, me: String, server: Option<String> }

impl<'a> Whose<'a> {
    pub fn new(core: &'a Core) -> Self {
        Whose { core, me: crate::jobs::known_as(&core.link.name()).to_string(), server: server_name(core) }
    }

    /// The device's name, and whether that is this one.
    pub fn of(&self, id: &str) -> (Option<String>, bool) {
        let here = self.core.media.as_ref().is_some_and(|m| m.file(id).is_some());
        (if here { Some(self.me.clone()) } else { self.server.clone() }, here)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_meant_for_the_server_goes_there() {
        assert!(for_the_server(br#"{"to":"server","key":"movie|p|1"}"#));
        for body in [&br#"{"to":"here"}"#[..], br#"{"key":"server"}"#, b"server", b""] { assert!(!for_the_server(body)); }
    }

    #[test]
    fn a_place_is_busy_while_something_moves() {
        let of = |state: &str| json!({ "items": [{ "state": "done" }, { "state": state }] });
        assert!(busy(&of("running")) && busy(&of("incoming")) && busy(&of("queued")));
        assert!(!busy(&of("paused")) && !busy(&of("failed")) && !busy(&json!({})));
    }
}
