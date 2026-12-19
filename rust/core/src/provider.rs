//! Core keeps a copy of each Xtream playlist's big lists (films, series and their categories) and serves the same
//! bytes to devices, so the provider sees one download instead of one per device, and a new device loads its
//! library from the home network. Devices parse the lists with their own code, so nothing here can drift from the
//! app's rules.
//!
//! Also the live channel lists (refreshed every ten minutes, served only while under half an hour old: event channels
//! are renamed per event) and the guide (XMLTV, every six hours). Sign-in checks and per-title info stay direct.
//!
//! The provider allows one connection at a time. A refresh runs only when the account shows no active stream, has
//! hard deadlines, and never retries in a loop. Provider addresses carry the login, so errors never include them.

use crate::link::Link;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The cached actions, in refresh order (series first: they're smaller and come up first in the app too).
pub const ACTIONS: [&str; 4] = ["get_series_categories", "get_series", "get_vod_categories", "get_vod_streams"];
pub const LIVE: [&str; 2] = ["get_live_categories", "get_live_streams"];
pub const GUIDE: &str = "xmltv";

/// How often each list is fetched, and how old a copy may be and still be served (older: devices go to the provider).
fn policy(action: &str) -> (Duration, Duration) {
    match action {
        // The whole live list is 22 MB: every 6 hours, for channels added or removed. Renamed event slots come from
        // the slot pass in between (see [Provider::run_slots]), so a copy stays good to serve for 8 hours.
        a if LIVE.contains(&a) => (Duration::from_secs(6 * 3600), Duration::from_secs(8 * 3600)),
        GUIDE => (Duration::from_secs(6 * 3600), Duration::from_secs(36 * 3600)),
        _ => (Duration::from_secs(6 * 3600), Duration::from_secs(14 * 86400)),
    }
}

fn all_actions() -> impl Iterator<Item = &'static str> { ACTIONS.into_iter().chain(LIVE).chain([GUIDE]) }

/// The lists each playlist kind keeps: Xtream everything; M3U and Stalker live only (as in the app,
/// whose VOD sync is Xtream-only), M3U with its declared guide if it has one.
fn actions_for(p: &Playlist) -> Vec<&'static str> {
    match p.kind.as_str() {
        "M3U" => vec!["get_live_categories", "get_live_streams", GUIDE],
        "STALKER" => vec!["get_live_categories", "get_live_streams"],
        _ => all_actions().collect(),
    }
}
const BUSY_RETRY: Duration = Duration::from_secs(20 * 60);

#[derive(Clone, Default, serde::Serialize)]
pub struct ListState { pub fetched_at: i64, pub bytes: u64, pub items: usize, pub last_error: Option<String> }

#[derive(Clone)]
struct Playlist { key: String, name: String, kind: String, url: String, username: String, password: String, mac: String, user_agent: String, epg_url: String }

pub struct Provider { pub deltas: Option<crate::deltas::Deltas>, force: std::sync::atomic::AtomicBool, live: bool, dir: PathBuf, link: Arc<Link>, state: Mutex<std::collections::BTreeMap<String, ListState>>, stalker: Mutex<std::collections::HashMap<String, (String, String, i64)>> }

impl Provider {
    /// [live]: also keep the live lists (every ten minutes). A helper doesn't: fewer provider requests from afar.
    pub fn new(dir: PathBuf, link: Arc<Link>, live: bool) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        let mut state = std::collections::BTreeMap::new();
        // What's on disk from before a restart.
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for source in entries.flatten() {
                for action in all_actions() {
                    let p = source.path().join(file_name(action));
                    if let Ok(meta) = std::fs::metadata(&p) {
                        let fetched_at = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
                        let items = std::fs::read_to_string(p.with_extension("count")).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
                        state.insert(format!("{}/{action}", source.file_name().to_string_lossy()), ListState { fetched_at, bytes: meta.len(), items, last_error: None });
                    }
                }
            }
        }
        let deltas = crate::deltas::Deltas::open(&dir.join("deltas.db")).map_err(|e| eprintln!("provider: change tracking off: {e}")).ok();
        // Live tracking started again: fetch the live list now, so the slot pass has something to work from.
        if deltas.as_ref().is_some_and(|d| d.live_reset) { state.retain(|k: &String, _| !k.ends_with("/get_live_streams")); }
        Arc::new(Provider { deltas, force: std::sync::atomic::AtomicBool::new(false), live, dir, link, state: Mutex::new(state), stalker: Mutex::new(std::collections::HashMap::new()) })
    }

    pub fn status(&self) -> Value { serde_json::to_value(&*self.state.lock().unwrap()).unwrap_or_default() }

    /// A cached list's file, for serving: only while it's fresh enough for its kind (see [policy]).
    pub fn file(&self, source_key: &str, action: &str) -> Option<PathBuf> {
        let p = self.cached_file(source_key, action)?;
        let age = std::fs::metadata(&p).ok()?.modified().ok()?.elapsed().unwrap_or_default();
        (age < policy(action).1).then_some(p)
    }

    /// The local UI can browse the last successful copy while a refresh is pending.
    /// The device-copy endpoint still requires a fresh file.
    pub(crate) fn cached_file(&self, source_key: &str, action: &str) -> Option<PathBuf> {
        if source_key.len() != 64 || !source_key.bytes().all(|b| b.is_ascii_hexdigit())
            || !all_actions().any(|a| a == action) { return None; }
        let p = self.dir.join(source_key).join(file_name(action));
        p.is_file().then_some(p)
    }

    /// Keys of the playlists core keeps lists for (every kind).
    pub fn sources(&self) -> Vec<String> { self.playlists().into_iter().map(|p| p.key).collect() }

    /// Xtream sources only: the ones with film/series lists to match and snapshot (M3U and Stalker are live-only).
    pub fn vod_sources(&self) -> Vec<String> { self.playlists().into_iter().filter(|p| p.kind == "XTREAM").map(|p| p.key).collect() }

    /// Each playlist's key and name, for showing its lists.
    pub fn names(&self) -> std::collections::HashMap<String, String> { self.playlists().into_iter().map(|p| (p.key, p.name)).collect() }

    fn playlists(&self) -> Vec<Playlist> {
        self.link.synced(|s| s.playlists.values().filter_map(|p| {
            let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let kind = text("kind");
            if !matches!(kind.as_str(), "XTREAM" | "M3U" | "STALKER") || p.get("enabled").and_then(Value::as_bool) == Some(false) { return None; }
            let url = text("url");
            let username = text("username");
            Some(Playlist { key: source_key(&kind, &url, &username), name: text("name"), kind, url: url.trim_end_matches('/').to_string(),
                username, password: text("password"), mac: text("macAddress"), user_agent: text("userAgent"), epg_url: text("epgUrl") })
        }).collect())
    }

    /// Runs for the life of core: fetches each playlist's lists when they're due (see [policy]).
    pub fn run(self: Arc<Self>) {
        std::thread::sleep(Duration::from_secs(20)); // let the account catch up first
        loop {
            let mut wait = Duration::from_secs(10 * 60);
            // "Refresh lists now" (a command from the control panel): every list is due.
            let forced = self.force.swap(false, std::sync::atomic::Ordering::SeqCst);
            let lists = self.playlists();
            let keys: Vec<String> = lists.iter().map(|p| p.key.clone()).collect();
            for p in lists {
                let actions = actions_for(&p);
                let mut due: Vec<&str> = actions.iter().copied().filter(|a| self.live || !LIVE.contains(a)).filter(|a| {
                    if forced { return true; }
                    let state = self.state.lock().unwrap().get(&format!("{}/{a}", p.key)).cloned().unwrap_or_default();
                    let age = Duration::from_millis((now_ms() - state.fetched_at).max(0) as u64);
                    let every = if state.last_error.is_some() { BUSY_RETRY } else { policy(a).0 };
                    if age < every { wait = wait.min(every - age); false } else { true }
                }).collect();
                if due.is_empty() { continue; }
                if self.link.in_app() {
                    // Copy from a server even while a provider stream is playing. Live lists
                    // are small compared with VOD and should be available first.
                    due.sort_by_key(|a| !LIVE.contains(a));
                    self.refresh(&p, &due, None);
                    continue;
                }
                match if p.kind == "XTREAM" { self.busy(&p) } else { Ok(false) } {
                    Ok(false) => self.refresh(&p, &due, Some(true)),
                    Ok(true) => { eprintln!("provider ({}): a stream is playing; refreshing later", p.name); wait = wait.min(BUSY_RETRY); }
                    Err(e) => { eprintln!("provider ({}): can't check the account: {e}", p.name); wait = wait.min(BUSY_RETRY); }
                }
            }
            // Sleeps until the next list is due, waking early for "refresh now" or when the account's lists change
            // (a core that just signed in had none when it last looked).
            let until = std::time::Instant::now() + wait.max(Duration::from_secs(60));
            while std::time::Instant::now() < until && !self.force.load(std::sync::atomic::Ordering::SeqCst)
                && self.playlists().iter().map(|p| p.key.as_str()).eq(keys.iter().map(String::as_str)) {
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }

    /// The slot pass, for the life of core (full cores only): event slots ("US| SOCCER PPV 3") are renamed as one event
    /// ends and the next is scheduled, far faster than the full live list (6-hourly). Each minute it re-reads up to
    /// twelve categories (see [crate::deltas::Deltas::busy_categories]): every 3 minutes for ones that changed in
    /// the last 2 hours, every 15 for the rest of the day's. Renames are recorded as changes, so devices pick them up
    /// with their next changes-only copy. On a timer only: nothing it finds makes it run again sooner.
    pub fn run_slots(self: Arc<Self>) {
        if !self.live { return; }
        let mut checked: std::collections::HashMap<(String, String), i64> = std::collections::HashMap::new();
        std::thread::sleep(Duration::from_secs(90));
        loop {
            std::thread::sleep(Duration::from_secs(60));
            let Some(deltas) = &self.deltas else { return };
            let now = now_ms();
            for p in self.playlists().into_iter().filter(|p| p.kind == "XTREAM") {
                // An embedded client should not contend with its own playing stream for slot refreshes.
                if self.link.in_app() && !matches!(self.busy(&p), Ok(false)) { continue; }
                // Busy categories (changed lately), then every event-slot category by its name (PPV, EVENT), so one
                // that comes to life between the 6-hourly full passes is found within half an hour.
                let busy: std::collections::HashMap<String, i64> = deltas.busy_categories(&p.key, "get_live_streams").into_iter().collect();
                let mut all: Vec<(String, i64)> = busy.iter().map(|(c, t)| (c.clone(), *t)).collect();
                for c in self.slot_categories(&p.key) { if !busy.contains_key(&c) { all.push((c, 0)); } }
                let mut due: Vec<(String, i64)> = all.into_iter().filter(|(c, last)| {
                    let every = if now - last < 2 * 3_600_000 { 3 * 60_000 } else if now - last < 86_400_000 { 15 * 60_000 } else { 30 * 60_000 };
                    now - checked.get(&(p.key.clone(), c.clone())).copied().unwrap_or(0) >= every
                }).collect();
                due.sort_by_key(|(c, _)| checked.get(&(p.key.clone(), c.clone())).copied().unwrap_or(0));
                let (mut renamed, mut cats) = (0usize, 0usize);
                for (c, _) in due.into_iter().take(12) {
                    checked.insert((p.key.clone(), c.clone()), now);
                    let (agent, _) = self.agent(&p, Duration::from_secs(30));
                    let url = format!("{}&category_id={}", Self::api_url(&p, Some("get_live_streams")), crate::search::enc(&c));
                    let mut body = Vec::new();
                    let ok = agent.get(&url).call().ok().map(|r| r.into_reader().take(8 << 20).read_to_end(&mut body).is_ok()).unwrap_or(false);
                    if !ok { continue; }
                    if let Ok(n) = deltas.apply_partial(&p.key, "get_live_streams", &body) { if n > 0 { renamed += n; cats += 1; } }
                }
                if renamed > 0 { eprintln!("provider ({}): slots: {renamed} renamed in {cats} categories", p.name); }
            }
        }
    }

    /// Live categories named as event slots ("US| SOCCER PPV", "US| PPV EVENT"), from core's copy of the categories.
    fn slot_categories(&self, key: &str) -> Vec<String> {
        let Ok(text) = std::fs::read_to_string(self.dir.join(key).join(file_name("get_live_categories"))) else { return Vec::new() };
        let Ok(Value::Array(cats)) = serde_json::from_str::<Value>(&text) else { return Vec::new() };
        cats.iter().filter_map(|c| {
            let name = c["category_name"].as_str()?.to_uppercase();
            let words: Vec<&str> = name.split(|ch: char| !ch.is_ascii_alphanumeric()).collect();
            let slot = words.iter().any(|w| matches!(*w, "PPV" | "EVENT" | "EVENTS")) && !words.contains(&"REPLAY");
            let id = c["category_id"].as_str().map(str::to_string).or_else(|| c["category_id"].as_i64().map(|i| i.to_string()))?;
            slot.then_some(id)
        }).collect()
    }

    /// Fetches every list of every playlist now (the provider's busy check still applies).
    pub fn refresh_now(&self) { self.force.store(true, std::sync::atomic::Ordering::SeqCst); }

    fn agent(&self, p: &Playlist, total: Duration) -> (ureq::Agent, String) {
        let ua = if p.user_agent.is_empty() { "jasktv-core".to_string() } else { p.user_agent.clone() };
        (ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout(total).user_agent(&ua).build(), ua)
    }

    fn api_url(p: &Playlist, action: Option<&str>) -> String {
        let mut u = format!("{}/player_api.php?username={}&password={}", p.url, crate::search::enc(&p.username), crate::search::enc(&p.password));
        if let Some(a) = action { u.push_str("&action="); u.push_str(a); }
        u
    }

    /// Whether idle background work (fingerprinting) may use this Xtream playlist's one connection now.
    pub fn idle_ok(&self, key: &str) -> bool {
        let Some(p) = self.playlists().into_iter().find(|p| p.key == key) else { return false };
        p.kind == "XTREAM" && matches!(self.busy(&p), Ok(false))
    }

    /// Whether the account has a stream open (its one connection in use).
    fn busy(&self, p: &Playlist) -> Result<bool, String> {
        let (agent, _) = self.agent(p, Duration::from_secs(30));
        let v: Value = agent.get(&Self::api_url(p, None)).call().map_err(redact)?.into_json().map_err(|_| "not JSON".to_string())?;
        let num = |k: &str| v["user_info"][k].as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v["user_info"][k].as_i64()).unwrap_or(0);
        Ok(num("active_cons") > 0)
    }

    /// One M3U/Stalker fetch writes both live lists (in the Xtream shapes, so serving, deltas and the
    /// guide work unchanged); returns the requested action's (bytes, items).
    fn fetch_synthetic(&self, p: &Playlist, dir: &std::path::Path, action: &str, previous: usize) -> Result<(u64, usize), String> {
        let _ = std::fs::create_dir_all(dir);
        let (streams, cats) = if p.kind == "M3U" { self.fetch_m3u(p, dir)? } else { self.fetch_stalker_lists(p)? };
        if action == "get_live_streams" && previous > 100 && streams.len() < previous / 2 {
            return Err(format!("only {} channels (was {previous}): looks like a bad reply", streams.len()));
        }
        let streams_done = Self::write_list(dir, "get_live_streams", &streams);
        let cats_done = Self::write_list(dir, "get_live_categories", &cats);
        if action == "get_live_categories" { cats_done } else { streams_done }
    }

    fn write_list(dir: &std::path::Path, action: &str, rows: &[Value]) -> Result<(u64, usize), String> {
        let tmp = dir.join(format!("{action}.part"));
        std::fs::write(&tmp, Value::Array(rows.to_vec()).to_string()).map_err(|e| e.to_string())?;
        let bytes = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        std::fs::rename(&tmp, dir.join(file_name(action))).map_err(|e| e.to_string())?;
        let _ = std::fs::write(dir.join(format!("{action}.count")), rows.len().to_string());
        Ok((bytes, rows.len()))
    }

    /// Parses an M3U playlist as the app's M3uParser does: EXTINF attributes + URL lines, first entry
    /// per tvg-id, categories synthesised from group-title. Each entry carries its direct "url".
    fn fetch_m3u(&self, p: &Playlist, dir: &std::path::Path) -> Result<(Vec<Value>, Vec<Value>), String> {
        let (agent, _) = self.agent(p, Duration::from_secs(120));
        let resp = agent.get(&p.url).call().map_err(redact)?;
        let reader = BufReader::with_capacity(1 << 16, resp.into_reader().take(1 << 28));
        let attrs_re = regex_lite::Regex::new(r#"([\w-]+)="([^"]*)""#).map_err(|e| e.to_string())?;
        let attrs = |line: &str| -> std::collections::HashMap<String, String> {
            attrs_re.captures_iter(line).filter_map(|c| Some((c.get(1)?.as_str().to_lowercase(), c.get(2)?.as_str().to_string()))).collect()
        };
        let mut streams: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut groups = std::collections::BTreeSet::new();
        let mut declared_epg: Option<String> = None;
        let mut pending: Option<(std::collections::HashMap<String, String>, String)> = None;
        for raw in reader.lines() {
            let line = raw.map_err(|e| format!("download cut off: {}", e.kind()))?;
            let line = line.trim();
            if line.is_empty() { continue; }
            if line.to_lowercase().starts_with("#extm3u") {
                let a = attrs(line);
                declared_epg = a.get("url-tvg").or_else(|| a.get("x-tvg-url")).cloned().or(declared_epg);
            } else if line.to_lowercase().starts_with("#extinf") {
                let a = attrs(line);
                let name = line.rsplit(',').next().map(str::trim).filter(|n| !n.is_empty())
                    .map(str::to_string).or_else(|| a.get("tvg-name").cloned()).unwrap_or_default();
                pending = Some((a, name));
            } else if line.starts_with('#') {
                continue;
            } else if let Some((a, name)) = pending.take() {
                if name.is_empty() { continue; }
                let tvg = a.get("tvg-id").map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or("");
                let id = if !tvg.is_empty() { format!("tvg:{tvg}") } else { format!("url:{}", fnv1a(line)) }
                    .replace('|', "-");
                if !seen.insert(id.clone()) { continue; }
                let group = a.get("group-title").map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or("");
                if !group.is_empty() { groups.insert(group.to_string()); }
                streams.push(serde_json::json!({
                    "stream_id": id, "name": name, "category_id": group,
                    "stream_icon": a.get("tvg-logo").or_else(|| a.get("logo")).cloned().unwrap_or_default(),
                    "epg_channel_id": tvg, "url": line,
                }));
            }
        }
        if streams.is_empty() { return Err("the playlist has no channels".into()); }
        if let Some(epg) = &declared_epg { let _ = std::fs::write(dir.join("epgurl.txt"), epg); }
        let cats: Vec<Value> = groups.into_iter().map(|g| serde_json::json!({ "category_id": g, "category_name": g })).collect();
        Ok((streams, cats))
    }

    /// Stalker/Ministra live lists, as the app's StalkerApi reads them. Each entry keeps the portal's
    /// "cmd", resolved to a short-lived URL at play time (see stalker_link).
    fn fetch_stalker_lists(&self, p: &Playlist) -> Result<(Vec<Value>, Vec<Value>), String> {
        let genres = self.stalker_call_retry(p, "itv", "get_genres", &[])
            .ok_or("the portal didn't answer (check the portal address and MAC)")?;
        let channels = self.stalker_call_retry(p, "itv", "get_all_channels", &[])
            .ok_or("the portal didn't answer (check the portal address and MAC)")?;
        let cats: Vec<Value> = genres.as_array().cloned().unwrap_or_default().iter().filter_map(|o| {
            let id = text(o, "id");
            if id.is_empty() { return None; }
            let t = text(o, "title");
            let name = if t.is_empty() { id.clone() } else { t };
            Some(serde_json::json!({ "category_id": id, "category_name": name }))
        }).collect();
        let data: Vec<Value> = match &channels {
            Value::Array(a) => a.clone(),
            Value::Object(_) => channels.get("data").and_then(Value::as_array).cloned().unwrap_or_default(),
            _ => Vec::new(),
        };
        if data.is_empty() { return Err("the portal has no channels for this MAC".into()); }
        let endpoint = self.stalker_session(p, false).map(|(e, _)| e).unwrap_or_default();
        let streams: Vec<Value> = data.iter().filter_map(|o| {
            let id = text(o, "id");
            let name = text(o, "name");
            if id.is_empty() || name.is_empty() { return None; }
            let logo = text(o, "logo");
            Some(serde_json::json!({
                "stream_id": id, "name": name, "category_id": text(o, "tv_genre_id"),
                "stream_icon": if logo.starts_with("http") || logo.is_empty() { logo } else { format!("{}/{logo}", stalker_origin(&endpoint).trim_end_matches('/')) },
                "epg_channel_id": text(o, "xmltv_id"), "cmd": text(o, "cmd"),
            }))
        }).collect();
        Ok((streams, cats))
    }

    /// A Stalker session: handshake (+ the MAG get_profile real portals expect), token cached per source.
    /// Endpoint, token on success.
    fn stalker_session(&self, p: &Playlist, force: bool) -> Option<(String, String)> {
        let mac = p.mac.trim();
        if mac.is_empty() { return None; }
        if !force {
            if let Some((e, t, until)) = self.stalker.lock().unwrap().get(&p.key).cloned() {
                if until > now_ms() { return Some((e, t)); }
            }
        }
        for endpoint in stalker_endpoints(&p.url) {
            let Some((token, random)) = self.stalker_handshake(p, &endpoint) else { continue };
            self.stalker_profile(p, &endpoint, &token, &random);
            self.stalker.lock().unwrap().insert(p.key.clone(), (endpoint.clone(), token.clone(), now_ms() + 4 * 60_000));
            return Some((endpoint, token));
        }
        None
    }

    fn stalker_handshake(&self, p: &Playlist, endpoint: &str) -> Option<(String, String)> {
        let url = format!("{endpoint}?type=stb&action=handshake&token=&JsHttpRequest=1-xml");
        let js = self.stalker_get(p, &url, None)?.get("js")?.clone();
        let token = text(&js, "token");
        (!token.is_empty()).then(|| (token, text(&js, "random")))
    }

    /// The full MAG identity a lot of portals require before serving channels (derived from the MAC,
    /// as the app does; portals that don't check it ignore it).
    fn stalker_profile(&self, p: &Playlist, endpoint: &str, token: &str, random: &str) {
        let mac = p.mac.trim();
        let (sn, device_id) = stb_identity(mac);
        let clean = |s: &str| s.replace('\\', "").replace('"', "");
        let metrics = format!("{{\"mac\":\"{}\",\"sn\":\"{sn}\",\"model\":\"MAG250\",\"type\":\"STB\",\"uid\":\"{device_id}\",\"random\":\"{}\"}}", clean(mac), clean(random));
        let enc = crate::search::enc;
        let url = format!("{endpoint}?type=stb&action=get_profile&hd=1&ver={}&num_banks=2&sn={sn}&stb_type=MAG250&client_type=STB&image_version=218&video_out=hdmi&device_id={device_id}&device_id2={device_id}&signature={}&auth_second_step=0&hw_version=1.7-BD-00&hw_version_2={}&not_valid_token=0&api_signature=262&metrics={}&timestamp={}&prehash=&JsHttpRequest=1-xml",
            enc(STB_VER), sha256_upper(&format!("{sn}{mac}{random}")), sha1_upper(mac), enc(&metrics), now_ms() / 1000);
        let _ = self.stalker_get(p, &url, Some(token));
    }

    /// One portal call's "js". None: the portal refused (a dropped session reads the same way).
    fn stalker_call(&self, p: &Playlist, endpoint: &str, token: &str, typ: &str, action: &str, extra: &[(&str, &str)]) -> Option<Value> {
        let mut url = format!("{endpoint}?type={typ}&action={action}");
        for (k, v) in extra { url.push_str(&format!("&{}={}", crate::search::enc(k), crate::search::enc(v))); }
        url.push_str("&JsHttpRequest=1-xml");
        self.stalker_get(p, &url, Some(token))?.get("js").cloned()
    }

    /// A call that survives a dropped session: re-handshake once and try again, as the app does.
    fn stalker_call_retry(&self, p: &Playlist, typ: &str, action: &str, extra: &[(&str, &str)]) -> Option<Value> {
        let (endpoint, token) = self.stalker_session(p, false)?;
        if let Some(v) = self.stalker_call(p, &endpoint, &token, typ, action, extra) { return Some(v); }
        let (endpoint, token) = self.stalker_session(p, true)?;
        self.stalker_call(p, &endpoint, &token, typ, action, extra)
    }

    fn stalker_get(&self, p: &Playlist, url: &str, token: Option<&str>) -> Option<Value> {
        let mac = p.mac.trim();
        let (_, device_id) = stb_identity(mac);
        let mut cookie = format!("mac={}; stb_lang=en; timezone=Europe/London; adid={}", crate::search::enc(mac), device_id.to_lowercase());
        if let Some(t) = token { cookie.push_str(&format!("; token={t}")); }
        let mut req = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout(Duration::from_secs(30)).build()
            .get(url).set("User-Agent", &stb_user_agent(p)).set("X-User-Agent", "Model: MAG250; Link: WiFi")
            .set("Referer", &format!("{}/c/", stalker_origin(url))).set("Cookie", &cookie);
        if let Some(t) = token { req = req.set("Authorization", &format!("Bearer {t}")); }
        let text: String = req.call().ok()?.into_string().ok()?;
        (!text.trim().is_empty()).then(|| serde_json::from_str(&text).ok()).flatten()
    }

    /// The playable URL behind a Stalker's channel cmd, minted now (it is short-lived).
    pub fn stalker_link(&self, url: &str, mac: &str, ua: &str, cmd: &str) -> Option<String> {
        let p = Playlist { key: source_key("STALKER", url, ""), name: String::new(), kind: "STALKER".into(),
            url: url.trim_end_matches('/').into(), username: String::new(), password: String::new(), mac: mac.into(),
            user_agent: ua.into(), epg_url: String::new() };
        let js = self.stalker_call_retry(&p, "itv", "create_link", &[("cmd", cmd), ("forced_storage", "0"), ("disable_ad", "0")])?;
        let link = js.get("cmd")?.as_str()?.trim();
        let at = link.find("http").unwrap_or(0);
        Some(link[at..].trim().to_string())
    }

    /// Proves a portal + MAC handshake (the add-playlist test).
    pub fn stalker_handshake_ok(&self, url: &str, mac: &str, ua: &str) -> bool {
        let p = Playlist { key: source_key("STALKER", url, ""), name: String::new(), kind: "STALKER".into(),
            url: url.trim_end_matches('/').into(), username: String::new(), password: String::new(), mac: mac.into(),
            user_agent: ua.into(), epg_url: String::new() };
        self.stalker_session(&p, true).is_some()
    }

    fn refresh(&self, p: &Playlist, due: &[&str], mut provider_allowed: Option<bool>) {
        let dir = self.dir.join(&p.key);
        let _ = std::fs::create_dir_all(&dir);
        for &action in due {
            let id = format!("{}/{action}", p.key);
            let before = self.state.lock().unwrap().get(&id).cloned().unwrap_or_default();
            let started = std::time::Instant::now();
            match self.fetch(p, action, &dir, before.items, before.bytes, &mut provider_allowed) {
                Ok((bytes, items)) => {
                    // What changed since the last copy, for devices asking with ?since=.
                    if let (Some(d), true) = (&self.deltas, crate::deltas::id_field(action).is_some()) {
                        let t = std::time::Instant::now();
                        match d.index(&p.key, action, &dir.join(file_name(action))) {
                            Ok((c, r)) if !LIVE.contains(&action) || c + r > 0 =>
                                eprintln!("provider ({}): {action}: {c} changed, {r} gone ({:.1} s)", p.name, t.elapsed().as_secs_f64()),
                            Ok(_) => {}
                            Err(e) => eprintln!("provider ({}): {action}: couldn't compare: {e}", p.name),
                        }
                    }
                    // Live lists every ten minutes would fill the log: only the big ones.
                    if !LIVE.contains(&action) { eprintln!("provider ({}): {action}: {items} items, {:.1} MB in {:.0} s", p.name, bytes as f64 / 1e6, started.elapsed().as_secs_f64()); }
                    self.state.lock().unwrap().insert(id, ListState { fetched_at: now_ms(), bytes, items, last_error: None });
                }
                Err(e) => {
                    eprintln!("provider ({}): {action}: {e}; keeping the previous copy", p.name);
                    // Retry failures after BUSY_RETRY rather than the normal six-hour list interval.
                    self.state.lock().unwrap().insert(id, ListState { fetched_at: now_ms(), last_error: Some(e), ..before });
                }
            }
        }
    }

    /// Downloads one list to a temporary file and keeps it only if it's a JSON array that hasn't collapsed.
    fn fetch(&self, p: &Playlist, action: &str, dir: &std::path::Path, previous: usize, previous_bytes: u64, provider_allowed: &mut Option<bool>) -> Result<(u64, usize), String> {
        let url = if action == GUIDE && p.kind == "M3U" {
            // An M3U playlist's own EPG address: the synced epgUrl, else the url-tvg its last fetch declared.
            let declared = if !p.epg_url.trim().is_empty() { p.epg_url.trim().to_string() }
                else { std::fs::read_to_string(dir.join("epgurl.txt")).unwrap_or_default().trim().to_string() };
            if declared.is_empty() { return Err("this playlist has no guide address".into()); }
            declared
        } else if action == GUIDE {
            // The playlist's own guide address when it has one (as the app does), else the provider's xmltv.php.
            if !p.epg_url.trim().is_empty() { p.epg_url.trim().to_string() }
            else { format!("{}/xmltv.php?username={}&password={}", p.url, crate::search::enc(&p.username), crate::search::enc(&p.password)) }
        } else { Self::api_url(p, Some(action)) };
        // M3U and Stalker live lists are synthesised from the playlist/portal (below), unless a server
        // in the account already has them synthesised.
        let synthetic = p.kind != "XTREAM" && LIVE.contains(&action);
        // Inside a client: the list as a jaskTV server in the account already has it (seconds over the home
        // network), else the provider.
        let from_server = if self.link.in_app() {
            self.link.servers().into_iter().find_map(|(base, secret)| {
                let a = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(2)).timeout(Duration::from_secs(600)).build();
                let r = a.get(&format!("{base}/xtream/{}/{action}", p.key)).set("Authorization", &format!("Bearer {secret}")).call().ok()?;
                eprintln!("provider ({}): {action}: copying from the jaskTV server at {base}", p.name);
                Some(r)
            })
        } else { None };
        if synthetic && from_server.is_none() {
            return self.fetch_synthetic(p, dir, action, previous);
        }
        let resp = match from_server {
            Some(r) => r,
            None => {
                // Check the provider only if no account server can supply this list (Xtream's one-stream
                // rule; M3U guides and the like have no such check).
                let allowed = if p.kind != "XTREAM" { true } else { match *provider_allowed {
                    Some(allowed) => allowed,
                    None => {
                        let allowed = matches!(self.busy(p), Ok(false));
                        *provider_allowed = Some(allowed);
                        allowed
                    }
                } };
                if !allowed { return Err("provider busy or unavailable; waiting to refresh".into()); }
                let (agent, _) = self.agent(p, Duration::from_secs(15 * 60));
                agent.get(&url).call().map_err(redact)?
            }
        };
        let tmp = dir.join(format!("{action}.part"));
        let mut out = std::io::BufWriter::new(std::fs::File::create(&tmp).map_err(|e| e.to_string())?);
        let bytes = std::io::copy(&mut resp.into_reader().take(1 << 30), &mut out).map_err(|e| format!("download cut off: {}", e.kind()))?;
        out.flush().map_err(|e| e.to_string())?;
        drop(out);
        if action == GUIDE {
            // XML (or gzip, which the app unpacks itself), and not collapsed to a fraction of the last copy.
            let mut head = [0u8; 64];
            let n = std::fs::File::open(&tmp).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
            let first = head[..n].iter().position(|b| !b.is_ascii_whitespace()).map(|i| &head[i..n]).unwrap_or(&[]);
            let looks_right = first.starts_with(b"<") || first.starts_with(&[0x1f, 0x8b]) || first.starts_with(&[0xef, 0xbb, 0xbf]);
            if !looks_right || (previous_bytes > 1_000_000 && bytes < previous_bytes / 3) {
                let _ = std::fs::remove_file(&tmp);
                return Err(if looks_right { format!("only {:.1} MB (was {:.1}): looks like a bad reply", bytes as f64 / 1e6, previous_bytes as f64 / 1e6) }
                    else { "the provider didn't send a guide".into() });
            }
            std::fs::rename(&tmp, dir.join(file_name(action))).map_err(|e| e.to_string())?;
            return Ok((bytes, 0));
        }
        let items = count_array(&tmp)?;
        if previous > 100 && items < previous / 2 {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("only {items} items (was {previous}): looks like a bad reply"));
        }
        std::fs::rename(&tmp, dir.join(file_name(action))).map_err(|e| e.to_string())?;
        let _ = std::fs::write(dir.join(format!("{action}.count")), items.to_string());
        Ok((bytes, items))
    }
}

/// How many elements a JSON array file holds, read as a stream (lists run to tens of MB). Not an array: an error.
fn count_array(path: &std::path::Path) -> Result<usize, String> {
    struct Counter(usize);
    impl<'de> serde::de::Visitor<'de> for Counter {
        type Value = usize;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("a JSON array") }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(mut self, mut seq: A) -> Result<usize, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() { self.0 += 1; }
            Ok(self.0)
        }
    }
    let mut reader = BufReader::with_capacity(1 << 16, std::fs::File::open(path).map_err(|e| e.to_string())?);
    let first = loop {
        let buf = reader.fill_buf().map_err(|e| e.to_string())?;
        match buf.iter().position(|b| !b.is_ascii_whitespace()) {
            Some(i) => break Some(buf[i]),
            None if buf.is_empty() => break None,
            None => { let n = buf.len(); reader.consume(n); }
        }
    };
    if first != Some(b'[') { return Err("the provider didn't send a list (empty, or an error page)".into()); }
    let mut de = serde_json::Deserializer::from_reader(reader);
    serde::Deserializer::deserialize_seq(&mut de, Counter(0)).map_err(|e| format!("not valid JSON ({})", e.classify() as u8))
}

fn file_name(action: &str) -> String { if action == GUIDE { "xmltv.xml".into() } else { format!("{action}.json") } }

/// The app's `LanCatalogue.sourceKey`: SHA-256 of "<kind>|<url without trailing />|<username>", hex.
pub fn source_key(kind: &str, url: &str, username: &str) -> String {
    let h = Sha256::digest(format!("{kind}|{}|{username}", url.trim_end_matches('/')).as_bytes());
    h.iter().map(|b| format!("{b:02x}")).collect()
}

fn text(v: &Value, k: &str) -> String { v.get(k).and_then(Value::as_str).unwrap_or("").to_string() }

/// FNV-1a, as the app's M3uParser stableHash (stable across processes, unlike a hash of the String).
fn fnv1a(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() { h ^= b as u64; h = h.wrapping_mul(0x100_0000_01b3); }
    format!("{h:x}")
}

fn sha256_upper(s: &str) -> String { Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02X}")).collect() }
fn sha1_upper(s: &str) -> String { sha1::Sha1::digest(s.as_bytes()).iter().map(|b| format!("{b:02X}")).collect() }
fn md5_upper(s: &str) -> String { format!("{:x}", md5::compute(s.as_bytes())).to_uppercase() }

/// The MAG identity a Stalker portal expects, derived from the MAC (serial, device id), as the app does.
fn stb_identity(mac: &str) -> (String, String) {
    let device_id = sha256_upper(&mac.to_uppercase());
    (md5_upper(mac)[..13].to_string(), device_id)
}

const STB_VER: &str = "ImageDescription: 0.2.18-r23-250; ImageDate: Wed Aug 29 10:49:53 EEST 2018; PORTAL version: 5.6.9; API Version: JS API version: 343; STB API version: 146; Player Engine version: 0x58c";
const DEFAULT_STB_UA: &str = "Mozilla/5.0 (QtEmbedded; U; Linux; C) AppleWebKit/533.3 (KHTML, like Gecko) MAG200 stbapp ver: 2 rev: 250 Safari/533.3";

fn stb_user_agent(p: &Playlist) -> String {
    if p.user_agent.is_empty() || p.user_agent == "OpenTV/0.1 (Android)" { DEFAULT_STB_UA.to_string() } else { p.user_agent.clone() }
}

/// scheme://host[:port] of a URL (for Referer and relative logos).
fn stalker_origin(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => format!("{scheme}://{}", rest.split('/').next().unwrap_or("")),
        None => url.to_string(),
    }
}

/// Candidate portal API endpoints for a portal URL, most common first (a trailing /c is the web path).
fn stalker_endpoints(url: &str) -> Vec<String> {
    let root = url.trim().trim_end_matches('/');
    let root = root.strip_suffix("/c").unwrap_or(root).trim_end_matches('/');
    ["portal.php", "c/portal.php", "server/load.php", "stalker_portal/server/load.php", "magLoad.php"]
        .iter().map(|p| format!("{root}/{p}")).collect()
}

/// A fetch error without the address (it holds the provider login).
fn redact(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("the provider answered HTTP {code}"),
        ureq::Error::Transport(t) => format!("can't reach the provider ({})", t.kind()),
    }
}

fn now_ms() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0) }
