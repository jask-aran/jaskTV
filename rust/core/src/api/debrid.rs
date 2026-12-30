//! Debrid services: whether a torrent is already in a paid service's cache, and a link from it when a torrent is played.
//!
//!  - GET  /api/debrid: which service is active, and whether each of the three has a key. Never the key.
//!  - POST /api/debrid/set {"service", "key"}: asks the service about the key before keeping it.
//!  - POST /api/debrid/remove {"service"}: forgets the active service's key.
//!
//! One service is active at a time, in the account's "debrid" setting ({service, key}), synced like playlists and
//! OpenSubtitles. Cache checks are read-only and answer "Instant" only when the service says so: a failure, a malformed
//! answer or a parallel array of another length marks nothing instant. Real-Debrid has no documented cache check, so it
//! is never asked while browsing; on play only, its magnet is added, looked at, and deleted again unless downloaded.
//!
//! Adding or opening a torrent happens only when it is played: checking never uses a paid service's add or download
//! endpoints. Links handed to a player are the service's own download links, never a link with the key in it. Errors
//! and notes are fixed sentences, so a key can't be echoed by whatever a service says.

use super::*;
use jasktv_engine::release;
use std::collections::HashSet;
use std::io::Read;
use std::sync::Mutex;

const SETTING: &str = "debrid";
const TORBOX: &str = "https://api.torbox.app";
const PREMIUMIZE: &str = "https://www.premiumize.me";
const REALDEBRID: &str = "https://api.real-debrid.com/rest/1.0";
/// How long a cache check's answer is trusted, failures included.
const CHECKED: Duration = Duration::from_secs(300);
/// How many hashes go in one check request.
const BATCH: usize = 100;
/// The most of a provider's answer that is read.
const LARGEST: u64 = 1 << 20;
/// How long a provider is waited for.
const WAIT: Duration = Duration::from_secs(8);

const TORBOX_NAME: &str = "TorBox";
const PREMIUMIZE_NAME: &str = "Premiumize";
const REALDEBRID_NAME: &str = "Real-Debrid";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Service {
    TorBox,
    Premiumize,
    RealDebrid,
}

impl Service {
    const ALL: [Service; 3] = [Service::TorBox, Service::Premiumize, Service::RealDebrid];
    pub(super) fn name(self) -> &'static str {
        match self {
            Service::TorBox => "torbox",
            Service::Premiumize => "premiumize",
            Service::RealDebrid => "realdebrid",
        }
    }
    pub(super) fn parse(name: &str) -> Option<Service> {
        match name.trim().to_ascii_lowercase().as_str() {
            "torbox" => Some(Service::TorBox),
            "premiumize" => Some(Service::Premiumize),
            "realdebrid" => Some(Service::RealDebrid),
            _ => None,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Service::TorBox => TORBOX_NAME,
            Service::Premiumize => PREMIUMIZE_NAME,
            Service::RealDebrid => REALDEBRID_NAME,
        }
    }
}

/// One torrent a source list wants checked. `hash` is the bare info hash; `magnet` and `file` may be empty.
#[derive(Clone, Copy, Debug)]
pub(super) struct TorrentRef<'a> {
    pub hash: &'a str,
    pub magnet: &'a str,
    pub file: &'a str,
    pub size: Option<u64>,
}

/// What playing an instant torrent got: a link from the service, or why it fell back to the usual engine.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Play {
    Link { url: String, headers: Vec<(String, String)> },
    Fallback(String),
}

#[derive(Clone, Debug, PartialEq)]
struct Key {
    service: Service,
    key: String,
}

struct Bases {
    torbox: String,
    premiumize: String,
    realdebrid: String,
}

/// One file in a torrent: its id there, its path, and its size when known.
type Entry = (i64, String, Option<u64>);

pub(super) struct Debrid {
    bases: Bases,
    /// By "<service>|<lower-case hash>": when it was checked, and whether it was cached.
    checks: Mutex<HashMap<String, (Instant, bool)>>,
    wait: Duration,
}

impl Debrid {
    /// No network, no disk, nothing read until a request asks.
    pub(super) fn new() -> Debrid {
        Debrid {
            bases: Bases { torbox: TORBOX.into(), premiumize: PREMIUMIZE.into(), realdebrid: REALDEBRID.into() },
            checks: Mutex::new(HashMap::new()),
            wait: WAIT,
        }
    }

    /// All three services at a fake address, for tests of routes that use the API's own Debrid.
    #[cfg(test)]
    pub(super) fn at(base: &str) -> Debrid {
        Debrid {
            bases: Bases { torbox: base.into(), premiumize: base.into(), realdebrid: base.into() },
            checks: Mutex::new(HashMap::new()),
            wait: Duration::from_secs(2),
        }
    }

    pub(super) fn status(&self, core: &Core) -> Value { status_json(active(core).as_ref()) }

    /// The active service's name and a short fingerprint of its key, so links kept for one key aren't reused for another.
    pub(super) fn active_scope(&self, core: &Core) -> Option<(String, String)> {
        let k = active(core)?;
        Some((k.service.name().to_string(), super::addons::short(&k.key)))
    }

    /// Verifies the key with the service first; only then replaces the account's one setting.
    pub(super) fn set(&self, core: &Core, s: Service, key: &str) -> Result<Value, String> {
        self.save(s, key, |v| core.link.put_record("st", SETTING, v))?;
        Ok(self.status(core))
    }

    /// Forgets the setting when it is `s`'s; another service's key is left alone.
    pub(super) fn remove(&self, core: &Core, s: Service) -> Result<Value, String> {
        if active(core).is_some_and(|k| k.service == s) {
            core.link.remove_and_share("st", SETTING, |_| {})?;
        }
        Ok(self.status(core))
    }

    /// Which of these torrents the active service already has, by each ref's own hash spelling.
    pub(super) fn check(&self, core: &Core, refs: &[TorrentRef]) -> HashMap<String, Service> {
        self.check_with(active(core).as_ref(), refs)
    }

    /// A link to play from the active service, or a note saying why the usual engine should play it instead.
    pub(super) fn open(&self, core: &Core, r: &TorrentRef, at: Option<(u32, u32)>) -> Play {
        self.open_with(active(core).as_ref(), r, at)
    }

    fn save(&self, s: Service, key: &str, put: impl FnOnce(Value) -> Result<(), String>) -> Result<(), String> {
        let key = key.trim();
        if key.is_empty() { return Err("Paste the key first.".into()); }
        self.verify(s, key)?;
        put(json!({ "service": s.name(), "key": key }))
    }

    fn call(&self, method: &str, url: &str, key: &str, body: Option<(&str, &str)>) -> Result<(u16, Value), ()> {
        static HTTP: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let http = HTTP.get_or_init(|| ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_secs(4)).user_agent("jaskTV").build());
        let request = http.request(method, url).timeout(self.wait).set("Authorization", &format!("Bearer {key}")).set("Accept", "application/json");
        let reply = match body {
            Some((kind, text)) => request.set("Content-Type", kind).send_string(text),
            None => request.call(),
        };
        let reply = match reply {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(_) => return Err(()),
        };
        let status = reply.status();
        let mut bytes = Vec::new();
        reply.into_reader().take(LARGEST).read_to_end(&mut bytes).map_err(|_| ())?;
        Ok((status, serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
    }

    /// Asks the service who the key belongs to. Business errors sent with HTTP 200 count as refusals too.
    fn verify(&self, s: Service, key: &str) -> Result<(), String> {
        let name = s.label();
        let url = match s {
            Service::TorBox => format!("{}/v1/api/user/me", self.bases.torbox),
            Service::Premiumize => format!("{}/api/account/info", self.bases.premiumize),
            Service::RealDebrid => format!("{}/user", self.bases.realdebrid),
        };
        let (status, v) = self.call("GET", &url, key, None).map_err(|()| offline(name))?;
        match (status, s) {
            (401 | 403, _) => Err(refused(name)),
            (429, _) => Err(busy(name)),
            (200, Service::TorBox) if v["success"] == true => Ok(()),
            (200, Service::TorBox) => Err(uncertain(name)),
            (200, Service::Premiumize) if v["status"] == "success" => Ok(()),
            (200, Service::Premiumize) if v["code"] == "authentication_failed" => Err(refused(name)),
            (200, Service::Premiumize) => Err(uncertain(name)),
            (200, Service::RealDebrid) if v["id"].is_number() || v["username"].is_string() => Ok(()),
            (200, Service::RealDebrid) => Err(uncertain(name)),
            _ => Err(uncertain(name)),
        }
    }

    fn check_with(&self, active: Option<&Key>, refs: &[TorrentRef]) -> HashMap<String, Service> {
        let Some(k) = active else { return HashMap::new() };
        // Real-Debrid has no documented instant-availability endpoint; its undocumented one is left alone.
        if k.service == Service::RealDebrid || refs.is_empty() { return HashMap::new(); }
        let scope = super::addons::short(&k.key);
        let mut pending: Vec<(String, String)> = Vec::new();
        {
            let mut cache = self.checks.lock().unwrap();
            cache.retain(|_, (at, _)| at.elapsed() < CHECKED);
            for r in refs {
                let norm = r.hash.trim().to_ascii_lowercase();
                if norm.is_empty() || cache.contains_key(&cache_key(k.service, &scope, &norm)) { continue; }
                if let Some(i) = pending.iter().position(|(h, _)| *h == norm) {
                    if pending[i].1.is_empty() { pending[i].1 = magnet_of(r, &norm); }
                } else {
                    let magnet = magnet_of(r, &norm);
                    pending.push((norm, magnet));
                }
            }
        }
        for chunk in pending.chunks(BATCH) {
            let hashes: Vec<String> = chunk.iter().map(|(h, _)| h.clone()).collect();
            let found = match k.service {
                Service::TorBox => self.torbox_check(&k.key, &hashes),
                Service::Premiumize => self.premiumize_check(&k.key, chunk),
                Service::RealDebrid => None,
            };
            let now = Instant::now();
            let mut cache = self.checks.lock().unwrap();
            for h in &hashes {
                let hit = found.as_ref().is_some_and(|set| set.contains(h));
                cache.insert(cache_key(k.service, &scope, h), (now, hit));
            }
        }
        let mut out = HashMap::new();
        let cache = self.checks.lock().unwrap();
        for r in refs {
            let norm = r.hash.trim().to_ascii_lowercase();
            if norm.is_empty() { continue; }
            if cache.get(&cache_key(k.service, &scope, &norm)).is_some_and(|(_, hit)| *hit) {
                out.insert(r.hash.to_string(), k.service);
            }
        }
        out
    }

    fn torbox_check(&self, key: &str, hashes: &[String]) -> Option<HashSet<String>> {
        let url = format!("{}/v1/api/torrents/checkcached?format=object", self.bases.torbox);
        let body = json!({ "hashes": hashes }).to_string();
        match self.call("POST", &url, key, Some(("application/json", body.as_str()))) {
            Ok((200, v)) => torbox_cached(&v),
            _ => None,
        }
    }

    fn premiumize_check(&self, key: &str, items: &[(String, String)]) -> Option<HashSet<String>> {
        let body = items.iter().map(|(_, m)| format!("items[]={}", crate::search::enc(m))).collect::<Vec<_>>().join("&");
        let url = format!("{}/api/cache/check", self.bases.premiumize);
        match self.call("POST", &url, key, Some(("application/x-www-form-urlencoded", body.as_str()))) {
            Ok((200, v)) => {
                let answers = premiumize_cached(&v, items.len())?;
                Some(items.iter().zip(answers).filter(|(_, ok)| *ok).map(|((hash, _), _)| hash.clone()).collect())
            }
            _ => None,
        }
    }

    fn open_with(&self, active: Option<&Key>, r: &TorrentRef, at: Option<(u32, u32)>) -> Play {
        let Some(k) = active else { return Play::Fallback("No debrid service is set up.".into()) };
        let name = k.service.label();
        let magnet = if !r.magnet.trim().is_empty() {
            r.magnet.trim().to_string()
        } else if !r.hash.trim().is_empty() {
            format!("magnet:?xt=urn:btih:{}", r.hash.trim())
        } else {
            return Play::Fallback(format!("{name} needs a torrent link to play it instantly. Playing it another way."));
        };
        if magnet.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Play::Fallback(format!("{name} couldn’t use that torrent link. Playing it another way."));
        }
        match k.service {
            Service::TorBox => self.torbox_open(&k.key, r, &magnet, at),
            Service::Premiumize => self.premiumize_open(&k.key, r, &magnet, at),
            Service::RealDebrid => self.realdebrid_open(&k.key, r, &magnet, at),
        }
    }

    fn torbox_open(&self, key: &str, r: &TorrentRef, magnet: &str, at: Option<(u32, u32)>) -> Play {
        let name = Service::TorBox.label();
        const BOUNDARY: &str = "----jasktvDebridBoundary9c1f";
        // Details are off by default, and then the create response has no file list to choose from.
        let body = format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"magnet\"\r\n\r\n{magnet}\r\n--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"details\"\r\n\r\ntrue\r\n--{BOUNDARY}--\r\n"
        );
        let kind = format!("multipart/form-data; boundary={BOUNDARY}");
        let (status, v) = match self.call("POST", &format!("{}/v1/api/torrents/createtorrent", self.bases.torbox), key, Some((kind.as_str(), body.as_str()))) {
            Ok(x) => x,
            Err(()) => return Play::Fallback(open_offline(name)),
        };
        if status != 200 && status != 201 { return Play::Fallback(open_status(name, status)); }
        if v["success"] != true { return Play::Fallback(open_failed(name)); }
        let Some(torrent_id) = v["data"]["torrent_id"].as_i64().filter(|n| *n > 0) else {
            return Play::Fallback(open_failed(name));
        };
        let mut files = v["data"]["details"]["files"].clone();
        if files.as_array().is_none_or(|f| f.is_empty()) {
            let url = format!("{}/v1/api/torrents/myitem?id={torrent_id}&files=true", self.bases.torbox);
            match self.call("GET", &url, key, None) {
                Ok((200, item)) if item["success"] == true => files = item["data"]["files"].clone(),
                Ok((200, _)) => return Play::Fallback(open_failed(name)),
                Ok((status, _)) => return Play::Fallback(open_status(name, status)),
                Err(()) => return Play::Fallback(open_offline(name)),
            }
        }
        let entries = entries_of(&files, &["name", "short_name"], "size");
        let Some(file_id) = pick(&entries, r, at) else { return Play::Fallback(open_failed(name)) };
        // Their download-link endpoint alone asks for the key as a query parameter; the player only ever gets the CDN
        // link it answers with, never this address.
        let url = format!("{}/v1/api/torrents/requestdl?token={}&torrent_id={torrent_id}&file_id={file_id}", self.bases.torbox, crate::search::enc(key));
        match self.call("GET", &url, key, None) {
            Ok((200, v)) if v["success"] == true => match v["data"].as_str().filter(|u| safe_link(u, key)) {
                Some(link) => Play::Link { url: link.to_string(), headers: Vec::new() },
                None => Play::Fallback(open_failed(name)),
            },
            Ok((status, _)) => Play::Fallback(open_status(name, status)),
            Err(()) => Play::Fallback(open_offline(name)),
        }
    }

    fn premiumize_open(&self, key: &str, r: &TorrentRef, magnet: &str, at: Option<(u32, u32)>) -> Play {
        let name = Service::Premiumize.label();
        let body = format!("src={}", crate::search::enc(magnet));
        let (status, v) = match self.call("POST", &format!("{}/api/transfer/directdl", self.bases.premiumize), key, Some(("application/x-www-form-urlencoded", body.as_str()))) {
            Ok(x) => x,
            Err(()) => return Play::Fallback(open_offline(name)),
        };
        if status != 200 || v["status"] != "success" {
            return Play::Fallback(if status == 401 || status == 403 || status == 429 { open_status(name, status) } else if status == 200 { open_failed(name) } else { open_status(name, status) });
        }
        let Some(content) = v["content"].as_array().filter(|c| !c.is_empty()) else {
            return Play::Fallback(open_failed(name));
        };
        let entries: Vec<Entry> = content.iter().enumerate().map(|(i, c)| (i as i64, c["path"].as_str().unwrap_or("").to_string(), c["size"].as_u64())).collect();
        let Some(ix) = pick(&entries, r, at) else { return Play::Fallback(open_failed(name)) };
        match content.get(ix as usize).and_then(|c| c["link"].as_str()).filter(|u| safe_link(u, key)) {
            Some(link) => Play::Link { url: link.to_string(), headers: Vec::new() },
            None => Play::Fallback(open_failed(name)),
        }
    }

    /// Experimental: adds the magnet only because a person pressed play, and deletes it again unless it is downloaded.
    fn realdebrid_open(&self, key: &str, r: &TorrentRef, magnet: &str, at: Option<(u32, u32)>) -> Play {
        let name = Service::RealDebrid.label();
        let base = &self.bases.realdebrid;
        let body = format!("magnet={}", crate::search::enc(magnet));
        let (status, added) = match self.call("POST", &format!("{base}/torrents/addMagnet"), key, Some(("application/x-www-form-urlencoded", body.as_str()))) {
            Ok(x) => x,
            Err(()) => return Play::Fallback(open_offline(name)),
        };
        if status != 200 && status != 201 { return Play::Fallback(open_status(name, status)); }
        let id = added["id"].as_str().unwrap_or("").trim().to_string();
        if !safe_id(&id) { return Play::Fallback(open_failed(name)); }
        let mut info = match self.real_info(key, &id) {
            Some(v) => v,
            None => {
                self.real_delete(key, &id);
                return Play::Fallback(open_failed(name));
            }
        };
        if info["status"].as_str() == Some("waiting_files_selection") {
            let entries = entries_of(&info["files"], &["path"], "bytes");
            let Some(chosen) = pick(&entries, r, at) else {
                self.real_delete(key, &id);
                return Play::Fallback(open_failed(name));
            };
            let body = format!("files={}", crate::search::enc(&chosen.to_string()));
            match self.call("POST", &format!("{base}/torrents/selectFiles/{id}"), key, Some(("application/x-www-form-urlencoded", body.as_str()))) {
                Ok((200..=299, _)) => {}
                Ok((status, _)) => {
                    self.real_delete(key, &id);
                    return Play::Fallback(open_status(name, status));
                }
                Err(()) => {
                    self.real_delete(key, &id);
                    return Play::Fallback(open_offline(name));
                }
            }
            info = match self.real_info(key, &id) {
                Some(v) => v,
                None => {
                    self.real_delete(key, &id);
                    return Play::Fallback(open_failed(name));
                }
            };
        }
        if info["status"].as_str() != Some("downloaded") {
            self.real_delete(key, &id);
            return Play::Fallback("Real-Debrid hasn’t got that cached yet, so it can’t play it instantly. Playing it another way.".into());
        }
        let Some(link) = real_link(&info, r, at) else { return Play::Fallback(open_failed(name)) };
        let body = format!("link={}", crate::search::enc(&link));
        match self.call("POST", &format!("{base}/unrestrict/link"), key, Some(("application/x-www-form-urlencoded", body.as_str()))) {
            Ok((200, v)) => match v["download"].as_str().filter(|u| safe_link(u, key)) {
                Some(url) => Play::Link { url: url.to_string(), headers: Vec::new() },
                None => Play::Fallback(open_failed(name)),
            },
            Ok((status, _)) => Play::Fallback(open_status(name, status)),
            Err(()) => Play::Fallback(open_offline(name)),
        }
    }

    fn real_info(&self, key: &str, id: &str) -> Option<Value> {
        match self.call("GET", &format!("{}/torrents/info/{id}", self.bases.realdebrid), key, None) {
            Ok((200, v)) if v.is_object() => Some(v),
            _ => None,
        }
    }

    fn real_delete(&self, key: &str, id: &str) {
        let _ = self.call("DELETE", &format!("{}/torrents/delete/{id}", self.bases.realdebrid), key, None);
    }
}

fn active(core: &Core) -> Option<Key> {
    let v = core.link.synced(|s| s.settings.get(SETTING).cloned());
    setting_of(v.as_ref())
}

fn setting_of(v: Option<&Value>) -> Option<Key> {
    let v = v?;
    let service = Service::parse(v["service"].as_str()?)?;
    let key = v["key"].as_str()?.trim();
    (!key.is_empty()).then(|| Key { service, key: key.to_string() })
}

fn status_json(active: Option<&Key>) -> Value {
    let on = active.map(|k| k.service);
    json!({
        "active": on.map(Service::name),
        "services": Service::ALL.iter().map(|s| json!({ "service": s.name(), "set": on == Some(*s) })).collect::<Vec<_>>(),
    })
}

fn cache_key(service: Service, scope: &str, hash: &str) -> String { format!("{}|{scope}|{hash}", service.name()) }

fn magnet_of(r: &TorrentRef, hash: &str) -> String {
    let magnet = r.magnet.trim();
    if magnet.is_empty() { format!("magnet:?xt=urn:btih:{hash}") } else { magnet.to_string() }
}

fn offline(name: &str) -> String { format!("Couldn’t reach {name}. Check your connection and try again.") }
fn busy(name: &str) -> String { format!("{name} is busy right now. Try again in a minute.") }
fn uncertain(name: &str) -> String { format!("{name} couldn’t confirm that key just now. Try again later.") }
fn refused(name: &str) -> String { format!("{name} didn’t accept that key.") }
fn open_failed(name: &str) -> String { format!("{name} couldn’t play it instantly. Playing it another way.") }
fn open_offline(name: &str) -> String { format!("Couldn’t reach {name}. Playing it another way.") }
fn open_status(name: &str, status: u16) -> String {
    match status {
        401 | 403 => format!("{name} didn’t accept the saved key. Playing it another way."),
        429 => format!("{name} is busy right now. Playing it another way."),
        _ => open_failed(name),
    }
}

/// TorBox's cached hashes: an object keyed by hash, or a list of objects with a `hash`. Each object must carry its own
/// hash agreeing with its key; any malformed entry makes the whole batch unknown.
fn torbox_cached(v: &Value) -> Option<HashSet<String>> {
    if v["success"] != true { return None; }
    let data = &v["data"];
    let mut out = HashSet::new();
    if let Some(map) = data.as_object() {
        for (key, entry) in map {
            if !entry.is_object() { return None; }
            let hash = entry["hash"].as_str().filter(|h| !h.trim().is_empty())?;
            if !key.trim().eq_ignore_ascii_case(hash.trim()) { return None; }
            out.insert(hash.trim().to_ascii_lowercase());
        }
        Some(out)
    } else if let Some(list) = data.as_array() {
        for item in list {
            if !item.is_object() { return None; }
            let hash = item["hash"].as_str().filter(|h| !h.trim().is_empty())?;
            out.insert(hash.trim().to_ascii_lowercase());
        }
        Some(out)
    } else {
        None
    }
}

/// Premiumize's parallel arrays, as long as every one of them has one entry per item and every answer is a boolean.
fn premiumize_cached(v: &Value, n: usize) -> Option<Vec<bool>> {
    if v["status"] != "success" { return None; }
    let answers = v["response"].as_array()?;
    if answers.len() != n { return None; }
    for field in ["filename", "filesize"] {
        let a = &v[field];
        if !a.is_null() && a.as_array().map_or(true, |a| a.len() != n) { return None; }
    }
    answers.iter().map(Value::as_bool).collect()
}

/// A player-ready link: http(s) only, and not carrying the saved key in plain or percent-encoded form.
fn safe_link(url: &str, key: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")) else { return false };
    if rest.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) { return false; }
    if key.is_empty() { return true; }
    if url.contains(key) { return false; }
    let encoded = crate::search::enc(key).to_ascii_lowercase();
    !url.to_ascii_lowercase().contains(encoded.as_str())
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn entries_of(files: &Value, names: &[&str], size_key: &str) -> Vec<Entry> {
    files
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let id = f["id"].as_i64()?;
            let name = names.iter().find_map(|k| f[*k].as_str().filter(|s| !s.is_empty())).unwrap_or("");
            Some((id, name.to_string(), f[size_key].as_u64()))
        })
        .collect()
}

/// The file a torrent's `file` names, else the episode asked for, else the largest eligible video. An episode that
/// can't be identified is not guessed at.
fn pick(entries: &[Entry], r: &TorrentRef, at: Option<(u32, u32)>) -> Option<i64> {
    if entries.is_empty() { return None; }
    let want = r.file.trim().to_ascii_lowercase();
    if !want.is_empty() {
        if let Some((id, ..)) = entries.iter().find(|(_, p, _)| release::is_video(p) && p.trim().to_ascii_lowercase() == want) { return Some(*id); }
        let base = want.rsplit(|c: char| c == '/' || c == '\\').next().unwrap_or("").to_string();
        if !base.is_empty() {
            let base_of = |p: &str| p.to_ascii_lowercase().rsplit(|c: char| c == '/' || c == '\\').next().unwrap_or("").to_string();
            if let Some((id, ..)) = entries.iter().find(|(_, p, _)| release::is_video(p) && base_of(p) == base) { return Some(*id); }
        }
    }
    let videos: Vec<&Entry> = entries.iter().filter(|(_, p, _)| release::is_video(p)).collect();
    if let Some((season, episode)) = at {
        return videos.iter().filter(|(_, p, _)| release::is_episode_file(p, season, episode)).max_by_key(|(_, _, n)| (*n).unwrap_or(0)).map(|(id, ..)| *id);
    }
    videos.iter().max_by_key(|(_, _, n)| (*n).unwrap_or(0)).map(|(id, ..)| *id)
}

fn selected(f: &Value) -> bool { f["selected"].as_i64() == Some(1) || f["selected"] == true }

/// The link for the chosen file, only when it is selected and the links line up one-to-one with selected files.
fn real_link(info: &Value, r: &TorrentRef, at: Option<(u32, u32)>) -> Option<String> {
    let files = info["files"].as_array()?;
    let links = info["links"].as_array()?;
    let entries = entries_of(&info["files"], &["path"], "bytes");
    let chosen = pick(&entries, r, at)?;
    let file = files.iter().find(|f| f["id"].as_i64() == Some(chosen))?;
    if !selected(file) { return None; }
    let order: Vec<i64> = files.iter().filter(|f| selected(f)).filter_map(|f| f["id"].as_i64()).collect();
    if order.len() != links.len() { return None; }
    let ix = order.iter().position(|id| *id == chosen)?;
    let link = links.get(ix)?.as_str().filter(|l| !l.is_empty())?;
    Some(link.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Clone, Debug)]
    struct Asked {
        method: String,
        path: String,
        auth: Option<String>,
        body: String,
    }

    #[derive(Default)]
    struct Pretend {
        asked: Vec<Asked>,
        /// Answers every request with this status instead.
        says: Option<u16>,
        /// Answers requests bearing these keys with these statuses.
        refuse: HashMap<String, u16>,
        /// Stalls these keys' answers, for timeout and late-answer tests.
        delays: HashMap<String, Duration>,
        torbox_cached: Option<Value>,
        premiumize_cached: Option<Value>,
        account_info: Option<Value>,
        torbox_added: Option<Value>,
        torbox_files: Option<Value>,
        requestdl: Option<Value>,
        directdl: Option<Value>,
        rd_info: Option<Value>,
        rd_info_after: Option<Value>,
        rd_unrestrict: Option<Value>,
    }

    fn pretend(set: impl FnOnce(&mut Pretend)) -> (String, Arc<Mutex<Pretend>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let mut p = Pretend::default();
        set(&mut p);
        let state = Arc::new(Mutex::new(p));
        let all = state.clone();
        std::thread::spawn(move || {
            for mut r in server.incoming_requests() {
                let all = all.clone();
                std::thread::spawn(move || {
                    let mut r = r;
                    let mut body = String::new();
                    let _ = r.as_reader().read_to_string(&mut body);
                    let method = r.method().to_string();
                    let url = r.url().to_string();
                    let auth = r
                        .headers()
                        .iter()
                        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case("authorization"))
                        .and_then(|h| h.value.as_str().strip_prefix("Bearer ").map(str::to_string));
                    let (code, answer, delay) = {
                        let mut s = all.lock().unwrap();
                        s.asked.push(Asked { method: method.clone(), path: url.clone(), auth: auth.clone(), body: body.clone() });
                        let (code, answer) = route(&mut s, &method, &url, &body, auth.as_deref());
                        let delay = auth.as_deref().and_then(|a| s.delays.get(a).copied());
                        (code, answer, delay)
                    };
                    if let Some(d) = delay { std::thread::sleep(d); }
                    let bytes = if code == 204 { Vec::new() } else { answer.to_string().into_bytes() };
                    let _ = r.respond(tiny_http::Response::from_data(bytes).with_status_code(code));
                });
            }
        });
        (base, state)
    }

    fn route(s: &mut Pretend, method: &str, url: &str, _body: &str, auth: Option<&str>) -> (u16, Value) {
        if let Some(code) = s.says { return (code, json!({ "error": "no" })); }
        if let Some(code) = auth.and_then(|a| s.refuse.get(a).copied()) { return (code, json!({ "error": "no" })); }
        let path = url.split('?').next().unwrap_or(url);
        match (method, path) {
            ("GET", "/v1/api/user/me") => (200, json!({ "success": true, "data": { "id": 1 } })),
            ("POST", "/v1/api/torrents/checkcached") => (200, s.torbox_cached.clone().unwrap_or_else(|| json!({ "success": true, "data": {} }))),
            ("GET", "/api/account/info") => (200, s.account_info.clone().unwrap_or_else(|| json!({ "status": "success" }))),
            ("POST", "/api/cache/check") => (200, s.premiumize_cached.clone().unwrap_or_else(|| json!({ "status": "success", "response": [] }))),
            ("GET", "/user") => (200, json!({ "id": 42, "username": "test" })),
            // Documented default: no `details` unless asked, so no file list here.
            ("POST", "/v1/api/torrents/createtorrent") => (200, s.torbox_added.clone().unwrap_or_else(|| {
                json!({ "success": true, "data": { "torrent_id": 7, "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "auth_id": "x" } })
            })),
            ("GET", "/v1/api/torrents/myitem") => (200, json!({ "success": true, "data": {
                "id": 7,
                "files": s.torbox_files.clone().unwrap_or_else(|| json!([{ "id": 3, "name": "Film.mkv", "size": 100 }])),
            } })),
            ("GET", "/v1/api/torrents/requestdl") => {
                let id = url.split("file_id=").nth(1).and_then(|q| q.split('&').next()).unwrap_or("0");
                (200, s.requestdl.clone().unwrap_or_else(|| json!({ "success": true, "data": format!("https://cdn.example/torbox/file/{id}") })))
            }
            ("POST", "/api/transfer/directdl") => (200, s.directdl.clone().unwrap_or_else(|| {
                json!({ "status": "success", "content": [{ "path": "Film.mkv", "size": 100, "link": "https://cdn.example/premiumize/film" }] })
            })),
            ("POST", "/torrents/addMagnet") => (201, json!({ "id": "rd1", "uri": "magnet:?xt=urn:btih:abc" })),
            ("GET", "/torrents/info/rd1") => {
                let after = s.asked.iter().any(|a| a.path.starts_with("/torrents/selectFiles/"));
                let v = if after { s.rd_info_after.clone() } else { s.rd_info.clone() };
                (200, v.unwrap_or_else(|| json!({
                    "status": "downloaded", "files": [{ "id": 4, "path": "Film.mkv", "bytes": 100, "selected": 1 }], "links": ["https://real.example/dl"]
                })))
            }
            ("POST", "/torrents/selectFiles/rd1") => (204, Value::Null),
            ("DELETE", "/torrents/delete/rd1") => (204, Value::Null),
            ("POST", "/unrestrict/link") => (200, s.rd_unrestrict.clone().unwrap_or_else(|| json!({ "download": "https://cdn.example/rd/film" }))),
            _ => (404, json!({ "error": "not found" })),
        }
    }

    fn on(base: &str) -> Debrid { Debrid::at(base) }

    fn key(service: Service, secret: &str) -> Key { Key { service, key: secret.into() } }

    fn film<'a>(hash: &'a str, magnet: &'a str) -> TorrentRef<'a> {
        TorrentRef { hash, magnet, file: "Film.mkv", size: Some(100) }
    }

    fn torbox_hit(hash: &str) -> Value {
        let mut data = serde_json::Map::new();
        data.insert(hash.to_string(), json!({ "hash": hash }));
        json!({ "success": true, "data": Value::Object(data) })
    }

    fn directdl(entries: &[(&str, u64, &str)]) -> Value {
        json!({ "status": "success", "content": entries.iter().map(|(p, s, l)| json!({ "path": p, "size": s, "link": l })).collect::<Vec<_>>() })
    }

    #[test]
    fn torbox_cached_hashes_are_read_from_an_object_or_a_list_in_batches() {
        let hashes: Vec<String> = (0..150).map(|i| format!("{:040x}", i + 1)).collect();
        let mut data = serde_json::Map::new();
        data.insert(hashes[0].to_ascii_uppercase(), json!({ "name": "A", "hash": hashes[0] }));
        data.insert(hashes[105].clone(), json!({ "name": "B", "hash": hashes[105].to_ascii_uppercase() }));
        let (base, p) = pretend(|p| p.torbox_cached = Some(json!({ "success": true, "data": Value::Object(data) })));
        let d = on(&base);
        let refs: Vec<TorrentRef<'_>> = hashes.iter().map(|h| TorrentRef { hash: h, magnet: "", file: "", size: None }).collect();
        let got = d.check_with(Some(&key(Service::TorBox, "tb-secret")), &refs);
        assert_eq!(got.len(), 2);
        assert_eq!(got.get(&hashes[0]), Some(&Service::TorBox));
        assert_eq!(got.get(&hashes[105]), Some(&Service::TorBox));
        let pockets = {
            let asked = p.lock().unwrap();
            let checks: Vec<&Asked> = asked.asked.iter().filter(|a| a.path.starts_with("/v1/api/torrents/checkcached")).collect();
            assert_eq!(checks.len(), 2, "150 hashes are sent in batches of at most 100");
            let sizes: Vec<usize> = checks.iter().map(|c| serde_json::from_str::<Value>(&c.body).unwrap()["hashes"].as_array().unwrap().len()).collect();
            assert_eq!(sizes, [100, 50]);
            assert!(checks.iter().all(|c| c.method == "POST" && c.auth.as_deref() == Some("tb-secret")));
            checks.len()
        };
        d.check_with(Some(&key(Service::TorBox, "tb-secret")), &refs);
        assert_eq!(p.lock().unwrap().asked.len(), pockets, "the answer is kept for five minutes");

        // The list form carries each hash in an object, in any case.
        p.lock().unwrap().torbox_cached = Some(json!({ "success": true, "data": [{ "hash": hashes[3].to_ascii_uppercase() }] }));
        let one = [TorrentRef { hash: &hashes[3], magnet: "", file: "", size: None }];
        let got = on(&base).check_with(Some(&key(Service::TorBox, "tb-secret")), &one);
        assert_eq!(got.get(&hashes[3]), Some(&Service::TorBox));
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn torbox_objects_must_carry_their_own_agreeing_hash() {
        const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let refs = [TorrentRef { hash: A, magnet: "", file: "", size: None }, TorrentRef { hash: B, magnet: "", file: "", size: None }];
        let object = |pairs: Vec<(&str, Value)>| {
            json!({ "success": true, "data": Value::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()) })
        };
        for bad in [
            object(vec![(A, json!({ "hash": B })), (B, Value::Null)]),
            object(vec![(A, json!({ "name": "A" }))]),
            object(vec![(A, json!({ "hash": B }))]),
            json!({ "success": true, "data": [{ "name": "A" }] }),
            json!({ "success": true, "data": [null] }),
        ] {
            let (base, _p) = pretend(|p| p.torbox_cached = Some(bad));
            let got = on(&base).check_with(Some(&key(Service::TorBox, "tb-secret")), &refs);
            assert!(got.is_empty(), "a malformed or conflicting object makes the whole batch unknown");
        }
        // The documented shape: each object names the same hash as its key.
        let (base, _p) = pretend(|p| {
            p.torbox_cached = Some(object(vec![(A, json!({ "hash": A, "name": "A", "size": 1 }))]));
        });
        let got = on(&base).check_with(Some(&key(Service::TorBox, "tb-secret")), &refs);
        assert_eq!(got.len(), 1);
        assert_eq!(got.get(A), Some(&Service::TorBox));
    }

    #[test]
    fn premiumize_parallel_arrays_are_trusted_only_when_their_lengths_match() {
        let (base, p) = pretend(|p| {
            p.premiumize_cached = Some(json!({ "status": "success", "response": [true, false], "filename": ["One", null], "filesize": ["1", 0] }));
        });
        let d = on(&base);
        let (a, b) = ("aaaa", "bbbb");
        let refs = [film(a, "magnet:?xt=urn:btih:aaaa"), film(b, "magnet:?xt=urn:btih:bbbb")];
        let got = d.check_with(Some(&key(Service::Premiumize, "pm-secret")), &refs);
        assert_eq!(got.len(), 1);
        assert_eq!(got.get(a), Some(&Service::Premiumize));
        let asked = p.lock().unwrap().asked.clone();
        assert_eq!(asked.len(), 1);
        assert_eq!((asked[0].method.as_str(), asked[0].path.as_str(), asked[0].auth.as_deref()), ("POST", "/api/cache/check", Some("pm-secret")));
        assert_eq!(asked[0].body, format!("items[]={}&items[]={}", crate::search::enc("magnet:?xt=urn:btih:aaaa"), crate::search::enc("magnet:?xt=urn:btih:bbbb")));

        // A short response, or a shorter sibling array, marks the whole batch unknown rather than pairing by position.
        for bad in [
            json!({ "status": "success", "response": [true] }),
            json!({ "status": "success", "response": [true, false], "filename": ["Only one"], "filesize": ["1", 0] }),
            json!({ "status": "success", "response": [true, "yes"] }),
            json!({ "status": "error", "message": "Not logged in", "code": "authentication_failed" }),
        ] {
            p.lock().unwrap().premiumize_cached = Some(bad);
            assert!(on(&base).check_with(Some(&key(Service::Premiumize, "pm-secret")), &refs).is_empty());
        }
    }

    #[test]
    fn realdebrid_is_never_asked_what_is_cached() {
        let (base, p) = pretend(|_| ());
        let refs = [film("abc", "magnet:?xt=urn:btih:abc")];
        assert!(on(&base).check_with(Some(&key(Service::RealDebrid, "rd-secret")), &refs).is_empty());
        assert!(p.lock().unwrap().asked.is_empty(), "no instant check exists in their public API, so none is made");
    }

    #[test]
    fn a_failed_check_keeps_the_saved_key_and_marks_nothing_instant() {
        let refs = [film("abc", "magnet:?xt=urn:btih:abc")];
        // 401 from TorBox, and the error never repeats the key.
        let (base, p) = pretend(|p| p.says = Some(401));
        let d = on(&base);
        let secret = "tb-secret-key";
        assert!(d.check_with(Some(&key(Service::TorBox, secret)), &refs).is_empty());
        let err = d.verify(Service::TorBox, secret).unwrap_err();
        assert!(err.contains("accept") && !err.contains(secret), "{err}");
        let saved = json!({ "service": "torbox", "key": secret });
        assert_eq!(setting_of(Some(&saved)), Some(key(Service::TorBox, secret)), "the stored setting is untouched");
        assert_eq!(status_json(setting_of(Some(&saved)).as_ref())["active"], json!("torbox"));
        assert!(!p.lock().unwrap().asked.iter().any(|a| a.path.contains(secret) || a.body.contains(secret)));

        // 429 from Premiumize.
        let (base, p) = pretend(|p| p.says = Some(429));
        let d = on(&base);
        assert!(d.check_with(Some(&key(Service::Premiumize, "pm-secret")), &refs).is_empty());
        let err = d.verify(Service::Premiumize, "pm-secret").unwrap_err();
        assert!(err.contains("busy") && !err.contains("pm-secret"), "{err}");
        assert_eq!(p.lock().unwrap().asked.len(), 2, "one check and one verification, and no retry");

        // A business error sent with HTTP 200 is not a cache answer.
        let (base, p) = pretend(|p| {
            p.premiumize_cached = Some(json!({ "status": "error", "message": "pm-secret failed", "code": "auth" }));
            p.account_info = Some(json!({ "status": "error", "message": "pm-secret failed", "code": "authentication_failed" }));
        });
        let d = on(&base);
        assert!(d.check_with(Some(&key(Service::Premiumize, "pm-secret")), &refs).is_empty());
        let err = d.verify(Service::Premiumize, "pm-secret").unwrap_err();
        assert!(err.contains("accept") && !err.contains("pm-secret"), "{err}");
        assert!(!p.lock().unwrap().asked.is_empty());

        // A timeout asks nothing more and keeps the setting.
        let (base, p) = pretend(|p| { p.delays.insert("tb-secret".into(), Duration::from_millis(900)); });
        let mut d = on(&base);
        d.wait = Duration::from_millis(150);
        let started = Instant::now();
        assert!(d.check_with(Some(&key(Service::TorBox, "tb-secret")), &refs).is_empty());
        assert!(started.elapsed() < Duration::from_millis(600), "it gave up at its own timeout");
        assert_eq!(p.lock().unwrap().asked.len(), 1);
    }

    #[test]
    fn no_debrid_account_makes_no_request_at_all() {
        let (base, p) = pretend(|_| ());
        let d = on(&base);
        let r = film("abc", "magnet:?xt=urn:btih:abc");
        assert!(d.check_with(None, &[r]).is_empty());
        assert!(matches!(d.open_with(None, &r, None), Play::Fallback(_)));
        assert!(p.lock().unwrap().asked.is_empty());
    }

    #[test]
    fn a_key_is_verified_before_it_is_saved() {
        let (base, p) = pretend(|_| ());
        let d = on(&base);
        let mut saved = Vec::new();
        d.save(Service::TorBox, " tb-secret ", |v| {
            saved.push(v);
            Ok(())
        })
        .unwrap();
        assert_eq!(saved, [json!({ "service": "torbox", "key": "tb-secret" })]);
        {
            let asked = p.lock().unwrap();
            assert_eq!(asked.asked.len(), 1);
            assert_eq!((asked.asked[0].method.as_str(), asked.asked[0].path.as_str(), asked.asked[0].auth.as_deref()), ("GET", "/v1/api/user/me", Some("tb-secret")));
        }

        // A refusal, and a business error sent with 200, store nothing.
        p.lock().unwrap().says = Some(401);
        let mut again = Vec::new();
        let err = d.save(Service::TorBox, "bad-secret", |v| {
            again.push(v);
            Ok(())
        })
        .unwrap_err();
        assert!(err.contains("accept") && !err.contains("bad-secret"), "{err}");
        assert!(again.is_empty(), "nothing is saved before the provider agrees");
        p.lock().unwrap().says = None;
        p.lock().unwrap().account_info = Some(json!({ "status": "error", "code": "authentication_failed", "message": "bad-secret" }));
        let err = d.save(Service::Premiumize, "bad-secret", |v| {
            again.push(v);
            Ok(())
        })
        .unwrap_err();
        assert!(err.contains("accept") && !err.contains("bad-secret"), "{err}");
        assert!(again.is_empty());

        // An empty key asks nothing; Real-Debrid is verified with /user.
        let before = p.lock().unwrap().asked.len();
        assert!(d.save(Service::RealDebrid, "  ", |v| {
            again.push(v);
            Ok(())
        })
        .is_err());
        assert_eq!(p.lock().unwrap().asked.len(), before);
        p.lock().unwrap().account_info = None;
        d.save(Service::RealDebrid, "rd-secret", |v| {
            again.push(v);
            Ok(())
        })
        .unwrap();
        assert_eq!(p.lock().unwrap().asked.last().unwrap().path, "/user");
        assert_eq!(again, [json!({ "service": "realdebrid", "key": "rd-secret" })]);
    }

    #[test]
    fn status_lists_the_three_services_and_never_the_key() {
        let v = status_json(Some(&key(Service::Premiumize, "pm-very-secret")));
        assert_eq!(v["active"], json!("premiumize"));
        assert_eq!(v["services"], json!([
            { "service": "torbox", "set": false },
            { "service": "premiumize", "set": true },
            { "service": "realdebrid", "set": false },
        ]));
        assert!(!v.to_string().contains("pm-very-secret"));
        let none = status_json(None);
        assert!(none["active"].is_null());
        assert_eq!(none["services"].as_array().unwrap().iter().filter(|s| s["set"] == true).count(), 0);
        assert_eq!(Service::parse(" TorBox "), Some(Service::TorBox));
        assert!(Service::parse("elsewhere").is_none());
        assert_eq!(setting_of(Some(&json!({ "service": "torbox", "key": "  " }))), None);
        assert_eq!(setting_of(Some(&json!({ "service": "other", "key": "k" }))), None);
    }

    #[test]
    fn open_links_carry_no_key_and_failures_fall_back() {
        let (base, p) = pretend(|_| ());
        let d = on(&base);
        let r = film("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "magnet:?xt=urn:btih:aaaa");
        match d.open_with(Some(&key(Service::TorBox, "tb-secret")), &r, None) {
            Play::Link { url, headers } => {
                assert_eq!(url, "https://cdn.example/torbox/file/3");
                assert!(headers.is_empty() && !url.contains("tb-secret"));
            }
            other => panic!("{other:?}"),
        }
        {
            let asked = p.lock().unwrap();
            let create = asked.asked.iter().find(|a| a.path == "/v1/api/torrents/createtorrent").unwrap();
            assert_eq!(create.method, "POST");
            assert_eq!(create.auth.as_deref(), Some("tb-secret"));
            assert!(create.body.contains("name=\"magnet\"") && create.body.contains("magnet:?xt=urn:btih:aaaa"));
            assert!(create.body.contains("name=\"details\"") && create.body.contains("\r\n\r\ntrue\r\n"), "the create asks for the file list");
            let dl = asked.asked.iter().find(|a| a.path.starts_with("/v1/api/torrents/requestdl")).unwrap();
            assert_eq!(dl.auth.as_deref(), Some("tb-secret"));
            assert!(dl.path.contains("torrent_id=7") && dl.path.contains("file_id=3"), "{}", dl.path);
            let token = format!("token={}", crate::search::enc("tb-secret"));
            assert!(dl.path.contains(token.as_str()), "their download-link endpoint asks for it there");
            assert!(!dl.path.contains("redirect=true"), "not as a permalink handed to the player");
        }
        match d.open_with(Some(&key(Service::Premiumize, "pm-secret")), &r, None) {
            Play::Link { url, headers } => {
                assert_eq!(url, "https://cdn.example/premiumize/film");
                assert!(headers.is_empty() && !url.contains("pm-secret"));
            }
            other => panic!("{other:?}"),
        }
        {
            let asked = p.lock().unwrap();
            let direct = asked.asked.iter().find(|a| a.path == "/api/transfer/directdl").unwrap();
            assert_eq!(direct.auth.as_deref(), Some("pm-secret"));
            assert_eq!(direct.body, format!("src={}", crate::search::enc("magnet:?xt=urn:btih:aaaa")));
        }

        // Failed opens fall back with a fixed note that repeats neither the key nor the service's own words.
        p.lock().unwrap().requestdl = Some(json!({ "success": false, "error": "tb-secret bad" }));
        let note = match d.open_with(Some(&key(Service::TorBox, "tb-secret")), &r, None) {
            Play::Fallback(n) => n,
            other => panic!("{other:?}"),
        };
        assert!(note.contains("another way") && !note.contains("tb-secret") && !note.contains("bad"), "{note}");
        p.lock().unwrap().directdl = Some(json!({ "status": "error", "message": "pm-secret refused" }));
        let note = match d.open_with(Some(&key(Service::Premiumize, "pm-secret")), &r, None) {
            Play::Fallback(n) => n,
            other => panic!("{other:?}"),
        };
        assert!(note.contains("another way") && !note.contains("pm-secret") && !note.contains("refused"), "{note}");
    }

    #[test]
    fn realdebrid_probes_only_when_played_and_deletes_a_torrent_it_cannot_stream() {
        let r = film("abc", "magnet:?xt=urn:btih:abc");
        // Cached: selection, then downloaded, then unrestricted.
        let (base, p) = pretend(|p| {
            p.rd_info = Some(json!({ "status": "waiting_files_selection", "files": [{ "id": 4, "path": "Film.mkv", "bytes": 100, "selected": 0 }] }));
            p.rd_info_after = Some(json!({ "status": "downloaded", "files": [{ "id": 4, "path": "Film.mkv", "bytes": 100, "selected": 1 }], "links": ["https://real.example/dl"] }));
        });
        let d = on(&base);
        match d.open_with(Some(&key(Service::RealDebrid, "rd-secret")), &r, None) {
            Play::Link { url, headers } => {
                assert_eq!(url, "https://cdn.example/rd/film");
                assert!(headers.is_empty() && !url.contains("rd-secret"));
            }
            other => panic!("{other:?}"),
        }
        {
            let asked = p.lock().unwrap();
            let paths: Vec<&str> = asked.asked.iter().map(|a| a.path.split('?').next().unwrap()).collect();
            assert_eq!(paths, ["/torrents/addMagnet", "/torrents/info/rd1", "/torrents/selectFiles/rd1", "/torrents/info/rd1", "/unrestrict/link"]);
            assert!(asked.asked.iter().all(|a| a.auth.as_deref() == Some("rd-secret") && !a.path.contains("rd-secret")));
            assert!(asked.asked.iter().all(|a| !a.path.contains("instantAvailability")), "their undocumented check is not used");
            assert!(asked.asked.iter().any(|a| a.path == "/torrents/selectFiles/rd1" && a.body == "files=4"));
            assert!(asked.asked.iter().any(|a| a.path == "/unrestrict/link" && a.body == format!("link={}", crate::search::enc("https://real.example/dl"))));
        }

        // Not downloaded: delete it again, say so, and never call unrestrict.
        let (base, p) = pretend(|p| {
            p.rd_info = Some(json!({ "status": "waiting_files_selection", "files": [{ "id": 4, "path": "Film.mkv", "bytes": 100, "selected": 0 }] }));
            p.rd_info_after = Some(json!({ "status": "downloading", "files": [{ "id": 4, "path": "Film.mkv", "bytes": 100, "selected": 1 }], "links": [] }));
        });
        let d = on(&base);
        let note = match d.open_with(Some(&key(Service::RealDebrid, "rd-secret")), &r, None) {
            Play::Fallback(n) => n,
            other => panic!("{other:?}"),
        };
        assert!(note.contains("cached") && note.contains("another way") && !note.contains("rd-secret"), "{note}");
        {
            let asked = p.lock().unwrap();
            assert!(asked.asked.iter().any(|a| a.method == "DELETE" && a.path == "/torrents/delete/rd1"));
            assert!(!asked.asked.iter().any(|a| a.path == "/unrestrict/link"));
        }

        // Already downloaded straight away: no selection step.
        let (base, p) = pretend(|p| {
            p.rd_info = Some(json!({ "status": "downloaded", "files": [{ "id": 4, "path": "Film.mkv", "bytes": 100, "selected": 1 }], "links": ["https://real.example/dl"] }));
        });
        let d = on(&base);
        assert!(matches!(d.open_with(Some(&key(Service::RealDebrid, "rd-secret")), &r, None), Play::Link { .. }));
        let asked = p.lock().unwrap();
        assert!(!asked.asked.iter().any(|a| a.path.starts_with("/torrents/selectFiles")));
        assert!(!asked.asked.iter().any(|a| a.method == "DELETE"));
    }

    #[test]
    fn torbox_playback_resolves_the_episode_file_and_falls_back_when_files_are_missing() {
        const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let r = TorrentRef { hash: HASH, magnet: "magnet:?xt=urn:btih:aaaa", file: "Show.S01", size: None };
        let (base, p) = pretend(|p| {
            p.torbox_files = Some(json!([
                { "id": 0, "name": "Show.S01E01.mkv", "size": 5000 },
                { "id": 1, "name": "Show.S01E02.mkv", "size": 4000 },
            ]));
        });
        let d = on(&base);
        match d.open_with(Some(&key(Service::TorBox, "tb-secret")), &r, Some((1, 2))) {
            Play::Link { url, .. } => assert_eq!(url, "https://cdn.example/torbox/file/1"),
            other => panic!("{other:?}"),
        }
        {
            let asked = p.lock().unwrap();
            let create = asked.asked.iter().find(|a| a.path == "/v1/api/torrents/createtorrent").unwrap();
            assert!(create.body.contains("name=\"details\"") && create.body.contains("\r\n\r\ntrue\r\n"), "the create asks for details");
            let item = asked.asked.iter().find(|a| a.path.starts_with("/v1/api/torrents/myitem")).unwrap();
            assert_eq!(item.auth.as_deref(), Some("tb-secret"));
            assert!(item.path.contains("id=7") && item.path.contains("files=true"), "{}", item.path);
            let dl = asked.asked.iter().find(|a| a.path.starts_with("/v1/api/torrents/requestdl")).unwrap();
            assert!(dl.path.contains("file_id=1") && !dl.path.contains("file_id=0"), "{}", dl.path);
        }

        // When details come with the create answer, no second request is made.
        p.lock().unwrap().torbox_added = Some(json!({ "success": true, "data": { "torrent_id": 7, "details": { "files": [
            { "id": 0, "name": "Show.S01E01.mkv", "size": 5000 },
            { "id": 1, "name": "Show.S01E02.mkv", "size": 4000 },
        ] } } }));
        let before = p.lock().unwrap().asked.iter().filter(|a| a.path.starts_with("/v1/api/torrents/myitem")).count();
        match on(&base).open_with(Some(&key(Service::TorBox, "tb-secret")), &r, Some((1, 2))) {
            Play::Link { url, .. } => assert_eq!(url, "https://cdn.example/torbox/file/1"),
            other => panic!("{other:?}"),
        }
        assert_eq!(p.lock().unwrap().asked.iter().filter(|a| a.path.starts_with("/v1/api/torrents/myitem")).count(), before);

        // No file list anywhere: fall back rather than pick file 0.
        let (base, p) = pretend(|p| p.torbox_files = Some(Value::Null));
        let note = match on(&base).open_with(Some(&key(Service::TorBox, "tb-secret")), &r, Some((1, 2))) {
            Play::Fallback(n) => n,
            other => panic!("{other:?}"),
        };
        assert!(note.contains("another way"), "{note}");
        assert!(!p.lock().unwrap().asked.iter().any(|a| a.path.starts_with("/v1/api/torrents/requestdl")), "no file is guessed");
    }

    #[test]
    fn episodes_are_matched_by_their_own_mark_not_a_prefix() {
        let r = TorrentRef { hash: "abc", magnet: "magnet:?xt=urn:btih:abc", file: "Show.S01", size: None };
        let (base, p) = pretend(|p| {
            p.directdl = Some(directdl(&[
                ("Show.S01E20.mkv", 500, "https://cdn.example/e20"),
                ("Show.S01E02.mkv", 100, "https://cdn.example/e02"),
            ]));
        });
        let d = on(&base);
        match d.open_with(Some(&key(Service::Premiumize, "pm-secret")), &r, Some((1, 2))) {
            Play::Link { url, .. } => assert_eq!(url, "https://cdn.example/e02"),
            other => panic!("{other:?}"),
        }
        p.lock().unwrap().directdl = Some(directdl(&[
            ("Show.1x01.mkv", 500, "https://cdn.example/e01"),
            ("Show.1x02.mkv", 100, "https://cdn.example/e02x"),
        ]));
        match d.open_with(Some(&key(Service::Premiumize, "pm-secret")), &r, Some((1, 2))) {
            Play::Link { url, .. } => assert_eq!(url, "https://cdn.example/e02x"),
            other => panic!("{other:?}"),
        }
        p.lock().unwrap().directdl = Some(directdl(&[
            ("Show.S01E02.720p.mkv", 100, "https://cdn.example/small"),
            ("Show.S01E02.1080p.mkv", 900, "https://cdn.example/big"),
        ]));
        match d.open_with(Some(&key(Service::Premiumize, "pm-secret")), &r, Some((1, 2))) {
            Play::Link { url, .. } => assert_eq!(url, "https://cdn.example/big"),
            other => panic!("{other:?}"),
        }
        p.lock().unwrap().directdl = Some(directdl(&[("Show.S01E20.mkv", 500, "https://cdn.example/e20")]));
        assert!(matches!(d.open_with(Some(&key(Service::Premiumize, "pm-secret")), &r, Some((1, 2))), Play::Fallback(_)), "an episode that isn't there isn't guessed at");
    }

    #[test]
    fn a_sample_is_skipped_and_the_largest_video_is_chosen() {
        let (base, p) = pretend(|p| {
            p.directdl = Some(directdl(&[
                ("sample.mkv", 900, "https://cdn.example/sample"),
                ("Film.mkv", 100, "https://cdn.example/film"),
            ]));
        });
        let d = on(&base);
        let r = TorrentRef { hash: "abc", magnet: "magnet:?xt=urn:btih:abc", file: "Film.2024.1080p", size: Some(1000) };
        match d.open_with(Some(&key(Service::Premiumize, "pm-secret")), &r, None) {
            Play::Link { url, .. } => assert_eq!(url, "https://cdn.example/film"),
            other => panic!("{other:?}"),
        }
        p.lock().unwrap().directdl = Some(directdl(&[
            ("Film.1080p.mkv", 100, "https://cdn.example/1080"),
            ("Film.2160p.mkv", 500, "https://cdn.example/2160"),
        ]));
        match d.open_with(Some(&key(Service::Premiumize, "pm-secret")), &r, None) {
            Play::Link { url, .. } => assert_eq!(url, "https://cdn.example/2160"),
            other => panic!("{other:?}"),
        }
        p.lock().unwrap().directdl = Some(directdl(&[
            ("Disc1/Film.mkv", 500, "https://cdn.example/d1"),
            ("Disc2/Film.mkv", 100, "https://cdn.example/d2"),
        ]));
        let exact = TorrentRef { hash: "abc", magnet: "magnet:?xt=urn:btih:abc", file: "Disc2/Film.mkv", size: None };
        match d.open_with(Some(&key(Service::Premiumize, "pm-secret")), &exact, None) {
            Play::Link { url, .. } => assert_eq!(url, "https://cdn.example/d2", "an exact path is kept before a basename"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn realdebrid_does_not_substitute_another_episode_or_a_missing_link() {
        let r = TorrentRef { hash: "abc", magnet: "magnet:?xt=urn:btih:abc", file: "Show.S01", size: None };
        let (base, p) = pretend(|p| {
            p.rd_info = Some(json!({
                "status": "downloaded",
                "files": [
                    { "id": 10, "path": "Show.S01E01.mkv", "bytes": 500, "selected": 1 },
                    { "id": 11, "path": "Show.S01E02.mkv", "bytes": 400, "selected": 0 },
                ],
                "links": ["https://real.example/e01"],
            }));
        });
        let note = match on(&base).open_with(Some(&key(Service::RealDebrid, "rd-secret")), &r, Some((1, 2))) {
            Play::Fallback(n) => n,
            other => panic!("{other:?}"),
        };
        assert!(note.contains("another way") && !note.contains("rd-secret"), "{note}");
        {
            let asked = p.lock().unwrap();
            assert!(!asked.asked.iter().any(|a| a.path == "/unrestrict/link"), "episode 1's link is not handed over for episode 2");
            assert!(!asked.asked.iter().any(|a| a.path.starts_with("/torrents/selectFiles")));
        }
        // Selected, but two selected files share one link: the mapping is ambiguous, so fall back.
        let (base, p) = pretend(|p| {
            p.rd_info = Some(json!({
                "status": "downloaded",
                "files": [
                    { "id": 10, "path": "Show.S01E01.mkv", "bytes": 500, "selected": 1 },
                    { "id": 11, "path": "Show.S01E02.mkv", "bytes": 400, "selected": 1 },
                ],
                "links": ["https://real.example/e01"],
            }));
        });
        assert!(matches!(on(&base).open_with(Some(&key(Service::RealDebrid, "rd-secret")), &r, Some((1, 2))), Play::Fallback(_)));
        assert!(!p.lock().unwrap().asked.iter().any(|a| a.path == "/unrestrict/link"));
        // Waiting for selection but the requested episode isn't in the list: delete and fall back, don't select everything.
        let (base, p) = pretend(|p| {
            p.rd_info = Some(json!({ "status": "waiting_files_selection", "files": [
                { "id": 10, "path": "Show.S01E20.mkv", "bytes": 500, "selected": 0 },
            ] }));
        });
        assert!(matches!(on(&base).open_with(Some(&key(Service::RealDebrid, "rd-secret")), &r, Some((1, 2))), Play::Fallback(_)));
        {
            let asked = p.lock().unwrap();
            assert!(!asked.asked.iter().any(|a| a.path.starts_with("/torrents/selectFiles")));
            assert!(asked.asked.iter().any(|a| a.method == "DELETE" && a.path == "/torrents/delete/rd1"));
        }
    }

    #[test]
    fn links_that_repeat_the_key_are_refused_for_every_service() {
        let r = film("abc", "magnet:?xt=urn:btih:abc");
        // TorBox: raw and percent-encoded.
        for (secret, link) in [
            ("tb-secret", "https://cdn.example/torbox/film?token=tb-secret"),
            ("tb/secret", "https://cdn.example/torbox/film?token=tb%2Fsecret"),
        ] {
            let (base, p) = pretend(|p| p.requestdl = Some(json!({ "success": true, "data": link })));
            let note = match on(&base).open_with(Some(&key(Service::TorBox, secret)), &r, None) {
                Play::Fallback(n) => n,
                other => panic!("{other:?}"),
            };
            assert!(note.contains("another way") && !note.contains(secret), "{note}");
            assert!(p.lock().unwrap().asked.iter().any(|a| a.path.starts_with("/v1/api/torrents/requestdl")));
        }
        // Premiumize.
        let (base, _p) = pretend(|p| {
            p.directdl = Some(directdl(&[("Film.mkv", 100, "https://cdn.example/pm?key=pm-secret")]));
        });
        let note = match on(&base).open_with(Some(&key(Service::Premiumize, "pm-secret")), &r, None) {
            Play::Fallback(n) => n,
            other => panic!("{other:?}"),
        };
        assert!(note.contains("another way") && !note.contains("pm-secret"), "{note}");
        // Real-Debrid: raw and percent-encoded.
        for (secret, link) in [
            ("rd-secret", "https://cdn.example/rd?key=rd-secret"),
            ("rd/secret", "https://cdn.example/rd?key=rd%2Fsecret"),
        ] {
            let (base, p) = pretend(|p| p.rd_unrestrict = Some(json!({ "download": link })));
            let note = match on(&base).open_with(Some(&key(Service::RealDebrid, secret)), &r, None) {
                Play::Fallback(n) => n,
                other => panic!("{other:?}"),
            };
            assert!(note.contains("another way") && !note.contains(secret), "{note}");
            assert!(p.lock().unwrap().asked.iter().any(|a| a.path == "/unrestrict/link"));
        }
    }

    #[test]
    fn cache_results_belong_to_the_key_that_asked() {
        const HASH: &str = "1111111111111111111111111111111111111111";
        let refs = [TorrentRef { hash: HASH, magnet: "", file: "", size: None }];
        // A miss under the old key doesn't hide the new key's answer.
        let (base, p) = pretend(|p| {
            p.torbox_cached = Some(torbox_hit(HASH));
            p.refuse.insert("old-key".into(), 401);
        });
        let d = on(&base);
        assert!(d.check_with(Some(&key(Service::TorBox, "old-key")), &refs).is_empty());
        assert_eq!(d.check_with(Some(&key(Service::TorBox, "new-key")), &refs).get(HASH), Some(&Service::TorBox));
        assert_eq!(p.lock().unwrap().asked.len(), 2);
        // A hit under the old key isn't reused by the replacement key.
        let (base, p) = pretend(|p| {
            p.torbox_cached = Some(torbox_hit(HASH));
            p.refuse.insert("new-key".into(), 401);
        });
        let d = on(&base);
        assert_eq!(d.check_with(Some(&key(Service::TorBox, "old-key")), &refs).get(HASH), Some(&Service::TorBox));
        assert!(d.check_with(Some(&key(Service::TorBox, "new-key")), &refs).is_empty());
        assert_eq!(p.lock().unwrap().asked.len(), 2);
        // A delayed old response doesn't overwrite the new key's result.
        let (base, p) = pretend(|p| {
            p.torbox_cached = Some(torbox_hit(HASH));
            p.refuse.insert("new-key".into(), 401);
            p.delays.insert("old-key".into(), Duration::from_millis(500));
        });
        let d = Arc::new(on(&base));
        let worker = {
            let d = d.clone();
            std::thread::spawn(move || {
                let refs = [TorrentRef { hash: HASH, magnet: "", file: "", size: None }];
                d.check_with(Some(&key(Service::TorBox, "old-key")), &refs)
            })
        };
        let started = Instant::now();
        loop {
            let heard = !p.lock().unwrap().asked.is_empty();
            if heard || started.elapsed() >= Duration::from_secs(2) { break; }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!p.lock().unwrap().asked.is_empty(), "the old-key check reached the server");
        assert!(d.check_with(Some(&key(Service::TorBox, "new-key")), &refs).is_empty());
        assert_eq!(worker.join().unwrap().get(HASH), Some(&Service::TorBox));
        assert_eq!(p.lock().unwrap().asked.len(), 2, "one check per key");
        assert!(d.check_with(Some(&key(Service::TorBox, "new-key")), &refs).is_empty(), "the late old answer didn't become the new key's answer");
        assert_eq!(p.lock().unwrap().asked.len(), 2, "the new key's miss is cached under its own scope");
        assert_eq!(d.check_with(Some(&key(Service::TorBox, "old-key")), &refs).get(HASH), Some(&Service::TorBox));
        assert_eq!(p.lock().unwrap().asked.len(), 2);
    }
}
