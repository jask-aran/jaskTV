//! The client API: everything a thin client (the Rune desktop and web clients, and the desktop app) needs to draw
//! jaskTV, composed here once so every client shows the same thing.
//!
//!  - GET  /api/home/movies, /api/home/shows: the featured titles, shelves (TMDB's trending, new and popular lists
//!    limited to what the account's playlists have, plus "Recently added to your server") and the full list.
//!  - GET  /api/browse?kind=movies|shows&scope=all|server|playlists&playlist=<uid>&q=&genre=&sort=title|recent|year|rating&offset=&limit=:
//!    the complete merged catalogue (provider + owned, one card per TMDB identity, `owned`/`playlists`
//!    availability flags), filtered, sorted and paginated. Home stays the curated landing.
//!  - GET  /api/library: Keep watching and your own media. GET /api/watching: Keep watching alone.
//!  - GET  /api/devices: your other devices, whether each is on this network, and what it's playing.
//!    POST /api/devices/<id>/command: a remote command for one of them (the app's RemoteCommand JSON).
//!  - GET  /api/search?q=: films and shows by name.
//!  - GET  /api/title/<movie|show>/<tmdb id>: TMDB's details (logo, cast, age rating, More like this) and what can be
//!    played (provider copies, provider episodes, your own files), each with its saved position.
//!  - GET  /api/season/<tmdb id>/<n>: TMDB's episode guide for a show nothing can play.
//!  - GET  /api/scores/<imdb id>: IMDb, Rotten Tomatoes and Metacritic.
//!  - POST /api/position {"key", "p", "d"} (ms): where playback is. Provider titles go to the account (the "wp"
//!    records the phone and TV sync), so every device resumes at the same place; your own files are kept here.
//!
//! The playlists' film and series lists are read from core's cached copies (provider.rs) and joined with core's TMDB
//! matches (matcher.rs) in the background; a request reads the latest join and never waits for it.

use crate::Core;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod servers;
mod remote_media;
mod live;
mod channels;
mod sports;
mod sources;
mod source_policy;
use source_policy::SourcePolicy;
mod warm;

pub struct Api {
    live: live::Guide,
    sports: Arc<sports::Sports>,
    remote_media: remote_media::RemoteMedia,
    warm: warm::Warmer,
    series_loads: crate::flight::Flights<Arc<Value>>,
    index: RwLock<Option<Arc<Index>>>,
    building: AtomicBool,
    dir: PathBuf,
    /// Saved positions of your own files (key "own:<file id>"): {"p", "d", "t"} in ms.
    own: Mutex<serde_json::Map<String, Value>>,
    /// Fingerprint-detected intro/credits by media key ({"intro", "credits"}), from prints clients
    /// sent during playback; the ranges also sync as "sk" records when signed in.
    skips: Mutex<HashMap<String, Value>>,
    /// An idle fingerprint pass is running (see idle_skips).
    skips_busy: AtomicBool,
    /// Single-worker queue for EfficientAT PCM classification (avoids concurrent ONNX/RAM spikes).
    pcm_queue: Mutex<VecDeque<PcmJob>>,
    pcm_ready: Condvar,
    pcm_started: AtomicBool,
    pcm_active: Mutex<Option<(String, bool)>>,
    /// The widest single PCM segment classified per media key and field (head/tail), and whether
    /// it covered the whole expected segment. Kept beside (not inside) the synced "sk" records, so
    /// an incomplete model proposal can be recognised locally and refined by a later, wider
    /// segment instead of blocking it forever; a missing entry is treated as incomplete.
    model_segs: Mutex<HashMap<(String, bool), ModelSeg>>,
    // A candidate from a partial segment is useful during this play, but only a completed
    // classification may publish a model range to disk or the account.
    model_partial: Mutex<HashMap<(String, bool), [f64; 2]>>,
    rankings: Mutex<HashMap<&'static str, (Instant, Arc<Vec<(&'static str, Vec<i64>)>>)>>,
    series: Mutex<HashMap<String, (Instant, Arc<Value>)>>,
    /// What ffprobe said about a media key's file: {duration, video, audio, width, height}.
    probes: Mutex<HashMap<String, Value>>,
    /// Where a provider URL redirects to, for a few minutes: each request ffmpeg makes to the provider's own URL is
    /// two round trips (the redirect, then the file), and a seek in an MKV makes about six requests.
    redirects: Mutex<HashMap<String, (Instant, String)>>,
    /// The torrents the last searches found, by source key (sources.rs).
    torrents: Mutex<HashMap<String, sources::Torrent>>,
    /// Provider files' sizes in bytes, by media key (asked once: a one-byte range request).
    sizes: Mutex<HashMap<String, u64>>,
}

struct PcmJob { link: Arc<crate::link::Link>, key: String, duration: f64, head: bool, from: f64, samples: Vec<f32>, idle: bool }

/// One classified PCM segment's coverage: [from, end] seconds and whether it was complete.
#[derive(Clone)]
struct ModelSeg { from: f64, end: f64, complete: bool }

struct Login { uid: String, url: String, user: String, pass: String, agent: String, name: String }

/// One playlist's copy of a film; `name` is the provider's own title for it ("4K | HDR | Title (2025) MULTI"), whose tags say which version it is.
struct FilmCopy { login: usize, stream: String, ext: String, quality: i32, added: i64, name: String }
struct ShowCopy { login: usize, series: String, quality: i32, added: i64 }

#[derive(Clone, Default)]
struct Info { tmdb: i64, title: String, year: Option<i64>, poster: Option<String>, backdrop: Option<String>, overview: Option<String>,
    genres: Vec<String>, rating: Option<f64>, network: Option<String>, network_logo: Option<String>, status: Option<String> }

struct Index {
    logins: Vec<Login>,
    films: HashMap<i64, Vec<FilmCopy>>,
    shows: HashMap<i64, Vec<ShowCopy>>,
    movies: HashMap<i64, Info>,
    tv: HashMap<i64, Info>,
    by_stream: HashMap<(usize, String), i64>,
    by_series: HashMap<(usize, String), (Option<i64>, String, Option<String>)>,
    /// Films and shows that can be played, A–Z.
    movie_order: Vec<i64>,
    show_order: Vec<i64>,
}

#[derive(Deserialize)]
struct VodRow { #[serde(default)] name: Value, #[serde(default)] stream_id: Value, #[serde(default)] container_extension: Value, #[serde(default)] added: Value }
#[derive(Deserialize)]
struct SeriesRow { #[serde(default)] name: Value, #[serde(default)] series_id: Value, #[serde(default)] tmdb: Value, #[serde(default)] last_modified: Value, #[serde(default)] cover: Value }

/// The playlists core holds (synced or local), for a client's settings. Passwords never leave core.
fn playlist_rows(core: &Core) -> Value {
    let mut rows: Vec<Value> = core.link.synced(|s| s.playlists.iter().map(|(uid, p)| {
        let t = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("");
        json!({ "uid": uid, "name": t("name"), "kind": t("kind"), "url": t("url"), "username": t("username"),
            "macAddress": t("macAddress"), "enabled": p["enabled"] != false })
    }).collect());
    rows.sort_by_key(|r| r["name"].as_str().unwrap_or("").to_lowercase());
    Value::Array(rows)
}

/// Adds a playlist from a client's settings form: {name?, kind (XTREAM|M3U|STALKER), url, username?, password?, macAddress?}.
/// The login is probed first so the form can show why it failed; core then mints the uid and writes the
/// synced-source record (locally while signed out, to the account when signed in).
fn add_playlist(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let err = |e: &str| (400, json!({ "error": e }));
    let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else { return err("expected a playlist"); };
    let kind = v["kind"].as_str().unwrap_or("XTREAM").trim().to_uppercase();
    if !matches!(kind.as_str(), "XTREAM" | "M3U" | "STALKER") { return err("unknown playlist kind"); }
    let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let mut url = text("url");
    if url.is_empty() { return err("Enter the playlist address"); }
    if !url.to_lowercase().starts_with("http://") && !url.to_lowercase().starts_with("https://") { url = format!("http://{url}"); }
    if kind == "XTREAM" {
        for cut in ["/player_api.php", "/panel_api.php", "/get.php", "/xmltv.php"] {
            url = url.split(cut).next().unwrap_or(&url).to_string();
        }
    }
    let url = url.trim_end_matches('/').to_string();
    let (username, password, mac) = (text("username"), text("password"), text("macAddress"));
    let ua = { let u = text("userAgent"); if u.is_empty() { "OpenTV/0.1 (Android)".to_string() } else { u } };
    let probe_err = |e: ureq::Error| match e {
        ureq::Error::Status(code, _) => format!("the provider answered HTTP {code}"),
        ureq::Error::Transport(t) => format!("couldn't reach it ({})", t.kind()),
    };
    let agent = |secs: u64| ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(secs)).timeout(Duration::from_secs(secs)).user_agent(&ua).build();
    match kind.as_str() {
        "XTREAM" => {
            if username.is_empty() || password.is_empty() { return err("Enter the Xtream username and password"); }
            let check = format!("{url}/player_api.php?username={}&password={}", crate::search::enc(&username), crate::search::enc(&password));
            match agent(10).get(&check).call() {
                Ok(r) => {
                    let ok = r.into_json::<Value>().is_ok_and(|j| j.get("user_info").is_some());
                    if !ok { return err("the provider didn't accept that login"); }
                }
                Err(e) => return (400, json!({ "error": probe_err(e) })),
            }
        }
        "M3U" => {
            match agent(15).get(&url).call() {
                Ok(r) => {
                    use std::io::Read as _;
                    let mut head = String::new();
                    let mut limited = r.into_reader().take(64 * 1024);
                    let _ = limited.read_to_string(&mut head);
                    if !head.trim_start().to_lowercase().starts_with("#extm3u") { return err("that isn't an M3U playlist"); }
                }
                Err(e) => return (400, json!({ "error": probe_err(e) })),
            }
        }
        _ => {
            if mac.is_empty() { return err("Enter the MAC address"); }
            if !core.provider.stalker_handshake_ok(&url, &mac, &ua) { return err("the portal didn't accept that MAC"); }
        }
    }
    let name = { let n = text("name"); if !n.is_empty() { n } else {
        url.split("://").nth(1).and_then(|r| r.split('/').next()).filter(|h| !h.is_empty()).map(str::to_string)
            .unwrap_or_else(|| if kind == "M3U" { "Playlist".into() } else { "Provider".into() }) } };
    let opt = |s: &str| if s.is_empty() { Value::Null } else { Value::String(s.to_string()) };
    let value = json!({ "name": name, "kind": kind, "url": url, "username": opt(&username), "password": opt(&password),
        "macAddress": opt(&mac), "epgUrl": opt(&text("epgUrl")), "userAgent": ua, "liveFormat": "HLS", "enabled": true });
    let uid = jasktv_engine::crypto::random_secret(12);
    match core.link.put_record("pl", &uid, value) {
        Ok(()) => (200, json!({ "ok": true, "uid": uid })),
        Err(e) => (400, json!({ "error": e })),
    }
}

fn set_playlist_enabled(core: &Core, uid: &str, body: Option<&[u8]>) -> (u16, Value) {
    let err = |e: &str| (400, json!({ "error": e }));
    let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else { return err("expected {enabled}"); };
    let Some(enabled) = v["enabled"].as_bool() else { return err("expected {enabled}"); };
    let Some(mut p) = core.link.synced(|s| s.playlists.get(uid).cloned()) else { return err("no such playlist"); };
    p["enabled"] = json!(enabled);
    match core.link.put_record("pl", uid, p) { Ok(()) => (200, json!({ "ok": true })), Err(e) => (400, json!({ "error": e })) }
}

fn remove_playlist(core: &Core, uid: &str) -> (u16, Value) {
    match core.link.remove_and_share("pl", uid, |_| {}) {
        Ok(()) => (200, json!({ "ok": true })),
        Err(e) => (400, json!({ "error": e })),
    }
}

/// Settings a client enrols into sync: one record per key, so devices changing different
/// settings never collide (the app's st collection, written through core).
const ENROLLED_KEYS: [&str; 7] = ["desktop.uiScale", "desktop.glass", "desktop.subtitles", "desktop.sourceHeight", "desktop.audioLanguage", "pinHash", "hiddenCategories"];

/// The API keys' state for a client's settings (set or not, last four — never the key itself),
/// plus the enrolled values a client applies into its own prefs.
fn settings_view(core: &Core) -> Value {
    core.link.synced(|s| {
        let masked = |k: &str| {
            let v = s.settings.get(k).and_then(Value::as_str).unwrap_or("").trim();
            let last4: String = v.chars().rev().take(4).collect::<String>().chars().rev().collect();
            json!({ "set": !v.is_empty(), "last4": last4 })
        };
        let mut values = serde_json::Map::new();
        for k in ENROLLED_KEYS {
            if let Some(v) = s.settings.get(k) { values.insert(k.to_string(), v.clone()); }
        }
        json!({ "tmdbKey": masked("tmdbKey"), "omdbKey": masked("omdbKey"), "values": values })
    })
}

/// Sets (or clears, with null/empty) API keys and enrolled settings: st records, local while signed out.
fn set_settings(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else {
        return (400, json!({ "error": "expected settings keys" }));
    };
    let mut keys: Vec<&str> = vec!["tmdbKey", "omdbKey"];
    keys.extend(ENROLLED_KEYS);
    for k in keys {
        let Some(val) = v.get(k) else { continue };
        let clear = val.is_null() || val.as_str().is_some_and(|s| s.trim().is_empty());
        let result = if clear { core.link.remove_and_share("st", k, |_| {}) }
            else { core.link.put_record("st", k, val.clone()) };
        if let Err(e) = result { return (400, json!({ "error": e })); }
    }
    (200, settings_view(core))
}

fn no_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; cmd.creation_flags(0x0800_0000); } // CREATE_NO_WINDOW
    #[cfg(not(windows))]
    let _ = cmd;
}

fn range_of(v: &Value) -> Option<[f64; 2]> {
    let a = v.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])
}

/// A range's own fingerprint frames, for live matching (capped: a reference, not the whole segment).
fn range_refs(range: Option<[f64; 2]>, from: f64, prints: &[u32], max_frames: usize) -> Vec<u32> {
    let Some(r) = range else { return Vec::new() };
    let a = (((r[0] - from) / crate::skips::STEP).floor()).max(0.0) as usize;
    let b = (((r[1] - from) / crate::skips::STEP).ceil()).max(0.0) as usize;
    if a >= prints.len() { return Vec::new(); }
    prints[a..b.min(prints.len()).min(a + max_frames)].to_vec()
}

/// Seconds of head (from 0) the idle pass fingerprints for an episode of `duration` seconds:
/// 40%, at most 10 minutes — the same lengths client taps use, so completeness is judged alike.
fn expected_head_len(duration: f64) -> f64 { (duration * 0.4).min(600.0) }

/// Seconds of tail (to the end) the idle pass fingerprints, as `expected_head_len` for the tail.
fn expected_tail_len(duration: f64) -> f64 { (duration * 0.3).min(360.0) }

/// Whether stored prints cover the expected head for `duration` (10% slack for decoder priming
/// and `-t` granularity). Judged against the episode's own length, so a short episode's complete
/// head is not forever "missing" under an absolute threshold — which made the idle pass refetch
/// it on every pass. Without a duration, the historical absolute thresholds stand.
fn head_prints_complete(p: &crate::skips::Prints, duration: f64) -> bool {
    if duration > 0.0 {
        p.head.len() as f64 >= expected_head_len(duration) / crate::skips::STEP * 0.9 - 2.0
    } else { p.head.len() >= 1200 }
}

fn tail_prints_complete(p: &crate::skips::Prints, duration: f64) -> bool {
    if duration > 0.0 {
        p.tail.len() as f64 >= expected_tail_len(duration) / crate::skips::STEP * 0.9 - 2.0
    } else { p.tail.len() >= 800 }
}

/// Whether one PCM segment [from, seg_end] is a complete classification pass for its field: a
/// head from the episode start reaching the expected head length, or a tail starting at or
/// before the expected tail start and reaching the episode end (15 s slack). Only complete
/// segments may permanently settle a field (see `classify_pcm`); anything shorter is partial
/// coverage whose proposals a later, wider segment may refine.
fn segment_complete(head: bool, from: f64, seg_end: f64, duration: f64) -> bool {
    if head {
        if from > 3.0 { return false; }
        if duration > 0.0 {
            seg_end >= expected_head_len(duration) - 15.0
        } else { seg_end - from >= 585.0 }
    } else if duration > 0.0 {
        from <= duration - expected_tail_len(duration) + 15.0 && seg_end >= duration - 15.0
    } else { false }
}

/// The TMDB show id a provider episode key ("ep|<uid>|<series>/<ep>") resolves to in this index.
fn tmdb_of_ep_key(ix: &Index, key: &str) -> Option<i64> {
    let rest = key.strip_prefix("ep|")?;
    let (uid, series_ep) = rest.split_once('|')?;
    let (series, _) = series_ep.split_once('/')?;
    let login = ix.logins.iter().position(|l| l.uid == uid)?;
    ix.by_series.get(&(login, series.to_string())).and_then(|v| v.0)
}

/// A stable short id for a media key's stored prints (the key itself has separators unfit for filenames).
fn print_id(key: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(key.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn text(v: &Value) -> String { match v { Value::String(s) => s.clone(), Value::Number(n) => n.to_string(), _ => String::new() } }
fn num(v: &Value) -> i64 { match v { Value::Number(n) => n.as_i64().unwrap_or(0), Value::String(s) => s.trim().parse().unwrap_or(0), _ => 0 } }
fn now_ms() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0) }

/// The app's quality rank from a provider name: 8K 500, 4K 400, HD 200, SD 100.
fn quality(name: &str) -> i32 {
    let n = name.to_uppercase();
    let has = |t: &str| n.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == t);
    if has("8K") || has("4320P") { 500 }
    else if has("4K") || has("UHD") || has("2160P") { 400 }
    else if has("QHD") || has("1440P") { 350 }
    else if has("FHD") || has("1080P") { 300 }
    else if has("HD") || has("720P") { 200 }
    else if has("SD") || has("480P") || has("576P") { 100 }
    else { 0 }
}

/// Provider names carry tags ("EN - The Office (2005) 4K"); keep the title (the desktop's `cleanTitle`).
pub fn clean_title(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if let Some(i) = s.find(|c: char| c == '-' || c == '|' || c == ':') {
        let head = s[..i].trim();
        if (2..=3).contains(&head.len()) && head.chars().all(|c| c.is_ascii_uppercase()) { s = s[i + 1..].trim().to_string(); }
    }
    let drop = ["4K", "UHD", "FHD", "HD", "SD", "HEVC", "H264", "H265", "H.264", "H.265", "MULTI", "VOSTFR"];
    s.split_whitespace().filter(|w| !drop.contains(&w.to_uppercase().as_str())).collect::<Vec<_>>().join(" ")
}

/// One canonical card per title for browse: provider titles keyed by TMDB id (quality/added from the
/// best copies, optionally restricted to one playlist login), flagged `owned` when the media server
/// has the same title (by TMDB id, falling back to the title+year key home() uses); server titles
/// with no provider match appended with `playlists: false`. Pure over its inputs, so it is unit-tested.
fn merged_catalogue(ix: &Index, shows: bool, owned_list: &[Owned], playlist: Option<&str>) -> Vec<Value> {
    let owned_list: Vec<&Owned> = owned_list.iter().filter(|o| o.show == shows).collect();
    let mut consumed: HashSet<usize> = HashSet::new();
    let mut out: Vec<Value> = Vec::new();
    let order = if shows { &ix.show_order } else { &ix.movie_order };
    for id in order {
        let (info, copies_q, copies_added): (&Info, Vec<i32>, Vec<i64>) = if shows {
            let Some(info) = ix.tv.get(id) else { continue };
            let copies: Vec<&ShowCopy> = ix.shows.get(id).map(|v| v.iter().collect()).unwrap_or_default();
            let copies: Vec<&&ShowCopy> = copies.iter().filter(|c| playlist.is_none_or(|uid| ix.logins.get(c.login).is_some_and(|l| l.uid == uid))).collect();
            if playlist.is_some() && copies.is_empty() { continue; }
            (info, copies.iter().map(|c| c.quality).collect(), copies.iter().map(|c| c.added).collect())
        } else {
            let Some(info) = ix.movies.get(id) else { continue };
            let copies: Vec<&FilmCopy> = ix.films.get(id).map(|v| v.iter().collect()).unwrap_or_default();
            let copies: Vec<&&FilmCopy> = copies.iter().filter(|c| playlist.is_none_or(|uid| ix.logins.get(c.login).is_some_and(|l| l.uid == uid))).collect();
            if playlist.is_some() && copies.is_empty() { continue; }
            (info, copies.iter().map(|c| c.quality).collect(), copies.iter().map(|c| c.added).collect())
        };
        let mut card = info_card(info, shows, copies_q.iter().max().copied().unwrap_or(0));
        card["added"] = json!(copies_added.iter().max().copied().unwrap_or(0));
        card["playlists"] = json!(true);
        let key = own_key(&info.title, info.year);
        let slot = owned_list.iter().position(|o| o.tmdb == Some(*id))
            .or_else(|| owned_list.iter().position(|o| o.own_key == key));
        card["owned"] = json!(slot.is_some());
        if let Some(slot) = slot { consumed.insert(slot); }
        out.push(card);
    }
    for (i, o) in owned_list.iter().enumerate() {
        if consumed.contains(&i) { continue; }
        let mut card = o.card.clone();
        card["owned"] = json!(true);
        if card["playlists"].is_null() { card["playlists"] = json!(false); }
        out.push(card);
    }
    out
}

/// Scope/search/genre filtering, sorting and pagination over merged catalogue cards.
fn browse_page(mut cards: Vec<Value>, scope: &str, q: &str, genre: &str, sort: &str, offset: usize, limit: usize) -> Value {
    match scope {
        "server" => cards.retain(|c| c["owned"] == true),
        "playlists" => cards.retain(|c| c["playlists"] == true),
        _ => {}
    }
    let q = q.trim().to_lowercase();
    if !q.is_empty() {
        cards.retain(|c| c["title"].as_str().unwrap_or("").to_lowercase().contains(&q));
    }
    if !genre.is_empty() {
        let genre = genre.to_lowercase();
        cards.retain(|c| c["genres"].as_array().is_some_and(|g| g.iter().any(|x| x.as_str().is_some_and(|x| x.to_lowercase() == genre))));
    }
    match sort {
        "recent" => cards.sort_by_key(|c| -c["added"].as_i64().unwrap_or(0)),
        "year" => cards.sort_by_key(|c| -c["year"].as_i64().unwrap_or(0)),
        "rating" => cards.sort_by(|a, b| b["rating"].as_f64().unwrap_or(0.0).total_cmp(&a["rating"].as_f64().unwrap_or(0.0))),
        _ => cards.sort_by(|a, b| a["title"].as_str().unwrap_or("").to_lowercase().cmp(&b["title"].as_str().unwrap_or("").to_lowercase())),
    }
    let total = cards.len();
    let items: Vec<Value> = cards.into_iter().skip(offset).take(limit).collect();
    json!({ "items": items, "total": total })
}

fn own_key(title: &str, year: Option<i64>) -> String {
    format!("{}|{}", title.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>(), year.unwrap_or(0))
}

fn img(path: Option<&str>, size: &str) -> Option<String> {
    path.filter(|p| p.starts_with('/')).map(|p| format!("https://image.tmdb.org/t/p/{size}{p}"))
}

impl Api {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        let own = std::fs::read(dir.join("positions.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let skips: HashMap<String, Value> = std::fs::read(dir.join("skips.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let model_segs: HashMap<(String, bool), ModelSeg> = std::fs::read(dir.join("model-segments.json")).ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.as_array().cloned())
            .map(|a| a.iter().filter_map(|e| {
                let key = e["key"].as_str()?.to_string();
                let head = e["head"].as_bool()?;
                Some(((key, head), ModelSeg { from: e["from"].as_f64()?, end: e["end"].as_f64()?, complete: e["complete"].as_bool().unwrap_or(false) }))
            }).collect())
            .unwrap_or_default();
        let _ = std::fs::create_dir_all(dir.join("fingerprints-provider"));
        Arc::new(Api { live: Default::default(), sports: Default::default(), remote_media: remote_media::RemoteMedia::new(dir.join("remote-media.cache")), warm: warm::Warmer::default(), series_loads: crate::flight::Flights::new(), index: RwLock::new(None), building: AtomicBool::new(false), dir, own: Mutex::new(own), skips: Mutex::new(skips), skips_busy: AtomicBool::new(false),
            pcm_queue: Mutex::new(VecDeque::new()), pcm_ready: Condvar::new(), pcm_started: AtomicBool::new(false), pcm_active: Mutex::new(None), model_segs: Mutex::new(model_segs), model_partial: Mutex::new(HashMap::new()),
            rankings: Mutex::new(HashMap::new()), series: Mutex::new(HashMap::new()), probes: Mutex::new(HashMap::new()),
            redirects: Mutex::new(HashMap::new()), torrents: Mutex::new(HashMap::new()), sizes: Mutex::new(HashMap::new()) })
    }

    /// Keeps the join fresh: at start, then every ten minutes (the lists change a few times a day).
    pub fn run(self: Arc<Self>, core: Arc<Core>) {
        self.warm.start(core.clone());
        if core.link.in_app() {
            let core = core.clone();
            std::thread::spawn(move || loop {
                core.api.remote_media.refresh(&core);
                std::thread::sleep(Duration::from_secs(3));
            });
        }
        let (mut seen, mut built) = (Value::Null, Instant::now());
        loop {
            // Again when a list or the matches changed (a fresh sign-in fills them over a minute or so), else every
            // ten minutes.
            let now = json!([core.provider.status(), core.matcher.status()]);
            if now != seen || built.elapsed() >= Duration::from_secs(600) {
                seen = now;
                built = Instant::now();
                self.rebuild(&core);
            }
            self.idle_skips(&core);
            std::thread::sleep(Duration::from_secs(10));
        }
    }

    fn rebuild(&self, core: &Core) {
        if self.building.swap(true, Ordering::SeqCst) { return; }
        let started = Instant::now();
        let index = build(core);
        eprintln!("api: {} films, {} shows ready in {:.1}s", index.movie_order.len(), index.show_order.len(), started.elapsed().as_secs_f32());
        let populated = !index.movie_order.is_empty() || !index.show_order.is_empty();
        *self.index.write().unwrap() = Some(Arc::new(index));
        if populated { self.warm.request(); }
        self.building.store(false, Ordering::SeqCst);
    }

    pub fn warm_library(&self) { self.warm.request(); }

    fn index(&self) -> Option<Arc<Index>> { self.index.read().unwrap().clone() }

    /// Answers /api/…; None for a path it doesn't know.
    pub fn handle(&self, core: &Core, parts: &[&str], query: &HashMap<String, String>, body: Option<&[u8]>) -> Option<(u16, Value)> {
        // Your other devices and their remote (lanpeer.rs): answered before the catalogue is ready.
        match parts {
            ["servers"] => {
                let status = servers::status(core);
                return Some((200, status));
            }
            // The media-server catalogue does not depend on the IPTV index. Let clients browse
            // cached or newly fetched owned media immediately, even while playlists are joining.
            ["owned"] => return Some((200, json!(owned(core).into_iter().map(|o| o.card).collect::<Vec<_>>()))),
            ["live"] => return Some((200, self.live.window(core, query))),
            ["live", "favourite"] => return Some(live::favourite(core, body)),
            ["live", "tv"] => return Some((200, live::tv(core))),
            ["live", "mytv"] => return Some(live::set_mytv(core, body)),
            ["live", "sports"] => return Some((200, sports::sports(core))),
            ["live", "teams"] => return Some(sports::teams(core, query)),
            ["live", "table"] => return Some(sports::table(core, query)),
            ["live", "prefs"] => return Some(sports::set_prefs(core, body)),
            // Playlists and the API keys: entered in a client's settings, signed in or not (local records
            // while signed out — see Link::flush_pending). Answered before the catalogue index exists.
            ["playlists"] => return Some((200, playlist_rows(core))),
            ["playlists", "add"] => return Some(add_playlist(core, body)),
            ["playlists", uid, "enabled"] => return Some(set_playlist_enabled(core, uid, body)),
            ["playlists", uid, "remove"] => return Some(remove_playlist(core, uid)),
            // A client that just paired with a standalone server hands this embedded core the mesh
            // key it received, so the LAN mesh works signed-out (see Link::mesh_identity).
            ["pair-mesh"] => return Some(match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).and_then(|v| v["key"].as_str().map(str::to_string)) {
                Some(k) => { core.link.set_paired_mesh(&k); (200, json!({ "ok": true })) }
                None => (400, json!({ "error": "expected {key}" })),
            }),
            ["settings"] => return Some(if body.is_some() { set_settings(core, body) } else { (200, settings_view(core)) }),
            // Fingerprints a client made from audio it already decoded for playback: core compares
            // them with neighbouring episodes and shares the ranges back (and to the account).
            ["skips"] => return Some((200, self.live_ranges(core, query.get("k").map(String::as_str).unwrap_or("")))),
            ["skips", "prints"] => return Some(self.ingest_prints(core, body)),
            // Resolve the receiving device's own copy before releasing a single-stream provider.
            ["devices", "resolve"] if core.link.in_app() => {
                let item = body.and_then(|b| serde_json::from_slice::<crate::CastItem>(b).ok());
                let key = item.and_then(|item| item.media_key());
                let ready = key.as_ref().is_some_and(|key| {
                    if let Some((uid, _)) = key.strip_prefix("live|").and_then(|s| s.split_once('|')) {
                        return core.link.synced(|s| s.playlists.get(uid).is_some_and(|p| p["enabled"] != false && p["kind"] == "XTREAM"));
                    }
                    self.index().and_then(|ix| self.source(core, &ix, &key)).is_some()
                });
                // A receiving client with parental controls needs the actual local channel category
                // before it releases the sender's stream. Return it only when requested.
                let category = if ready && query.contains_key("category") {
                    key.as_deref().and_then(|key| key.strip_prefix("live|")).and_then(|key| {
                        let guide = self.live.window(core, query);
                        guide["channels"].as_array()?.iter()
                            .find(|channel| channel["key"].as_str() == Some(key))?
                            ["category"].as_str().map(str::to_owned)
                    })
                } else { None };
                return Some((200, json!({"ready":ready,"category":category})));
            }
            ["devices"] => return Some((200, core.lan.devices())),
            ["devices", id, "command"] => return Some(match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(c) if c["type"].is_string() => if core.lan.command(id, c) { (200, json!({ "sent": true })) }
                    else { (409, json!({ "error": "that device isn't on this network right now" })) },
                _ => (400, json!({ "error": "expected a command with a type" })),
            }),
            _ => {}
        }
        let Some(ix) = self.index() else { return Some((503, json!({ "error": "the server is still reading your playlists" }))) };
        let policy = SourcePolicy::from_query(query);
        Some(match parts {
            ["home", kind @ ("movies" | "shows")] => (200, self.home(core, &ix, *kind == "shows", true)),
            ["browse"] => (200, self.browse(core, &ix, query)),
            ["library"] | ["watching"] => {
                let activity = self.activity(core, &ix, policy);
                let watching = self.visible_watching(core, &activity);
                self.warm.observe(&watching, true);
                if parts[0] == "watching" { (200, Value::Array(watching)) } else {
                    let cards = owned(core).into_iter().map(|o| o.card).collect::<Vec<_>>();
                    self.warm.observe(&cards, false);
                    (200, json!({ "watching": watching, "owned": cards, "watchlist": self.watchlist(core, &ix, &activity) }))
                }
            }
            ["search"] => (200, search(core, &ix, query.get("q").map(String::as_str).unwrap_or(""))),
            ["title", kind @ ("movie" | "show"), id] => match id.parse::<i64>() {
                Ok(id) => (200, self.title(core, &ix, *kind == "show", id, policy)),
                Err(_) => (400, json!({ "error": "bad id" })),
            },
            ["season", id, n] => (200, season(core, id, n)),
            ["scores", imdb] => (200, scores(core, imdb)),
            ["probe"] => match query.get("k").and_then(|k| self.probe(core, &ix, k)) {
                Some(v) => (200, v),
                None => (404, json!({ "error": "can't open that" })),
            },
            ["sources", kind @ ("movie" | "show"), id] => match id.parse::<i64>() {
                Ok(id) => {
                    let n = |k: &str| query.get(k).and_then(|v| v.parse::<i64>().ok());
                    let at = n("s").zip(n("e"));
                    (200, self.sources(core, &ix, *kind == "show", id, at, query.get("torrents").is_some_and(|t| t == "1"), policy))
                }
                Err(_) => (400, json!({ "error": "bad id" })),
            },
            ["save"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.save(core, &ix, &v) { Ok(id) => (200, json!({ "ok": true, "id": id })), Err(e) => (400, json!({ "error": e })) },
                None => (400, json!({ "error": "expected {key, tmdb, show, season, episode}" })),
            },
            ["saves"] => match &core.library { Some(l) => (200, l.list()), None => (404, json!({ "error": "this server has no library" })) },
            ["saves", id, "remove"] => match &core.library {
                Some(l) if l.remove(id) => (200, json!({ "ok": true })),
                _ => (404, json!({ "error": "not found" })),
            },
            ["watchlist"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.set_watchlist(core, &ix, &v) {
                    Ok(()) => (200, json!({"watchlist": self.watchlist(core, &ix, &self.activity(core, &ix, policy))})),
                    Err(e) => (400, json!({"error": e})),
                },
                None => (400, json!({"error": "expected {tmdb, show, saved}"})),
            },
            ["sourcepref"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.set_source_pref(core, &v) {
                    Ok(()) => (200, json!({"ok": true})),
                    Err(e) => (400, json!({"error": e})),
                },
                None => (400, json!({"error": "expected {key, tmdb, show, season, episode, saved}"})),
            },
            ["watching", "remove"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.dismiss_watching(core, &ix, &v) {
                    Ok(()) => (200, json!({"watching": self.watching(core, &ix)})),
                    Err(e) => (400, json!({"error": e})),
                },
                None => (400, json!({"error": "expected a title identity and activity timestamp"})),
            },
            ["position"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.save_position(core, &ix, &v) { Ok(()) => (200, json!({ "ok": true })), Err(e) => (400, json!({ "error": e })) },
                None => (400, json!({ "error": "expected {key, p, d}" })),
            },
            _ => return None,
        })
    }

    // ---- playback -----------------------------------------------------------------------------------------------

    /// Where a media key's file is: a provider URL with the playlist's user agent, or a file on this PC.
    fn source(&self, core: &Core, ix: &Index, key: &str) -> Option<(String, Option<String>)> {
        if let Some(id) = key.strip_prefix("own:") {
            if let Some(path) = core.media.as_ref().and_then(|media| media.file(id)) {
                return Some((path.to_string_lossy().into_owned(), None));
            }
            if core.link.in_app() && self.remote_media.contains(core, id) {
                return Some((format!("{}/api/direct?k={}", core.link.local_url(), crate::search::enc(key)), None));
            }
            return None;
        }
        if key.starts_with("tor:") { return self.torrent_url(core, key, "127.0.0.1").map(|u| (u, None)); }
        if key.starts_with("past|") { return live::past(core, key); }
        let mut parts = key.splitn(3, '|');
        let (kind, uid, rest) = (parts.next()?, parts.next()?, parts.next()?);
        let li = ix.logins.iter().position(|l| l.uid == uid)?;
        let l = &ix.logins[li];
        let agent = (!l.agent.is_empty()).then(|| l.agent.clone());
        match kind {
            "movie" => {
                let tmdb = ix.by_stream.get(&(li, rest.to_string()))?;
                let copy = ix.films.get(tmdb)?.iter().find(|c| c.login == li && c.stream == rest)?;
                Some((format!("{}/movie/{}/{}/{}.{}", l.url, l.user, l.pass, copy.stream, copy.ext), agent))
            }
            "ep" => {
                let (series, id) = rest.split_once('/')?;
                let info = self.series_info(core, ix, li, series, false)?;
                let lists: Vec<&Value> = match &info["episodes"] { Value::Object(m) => m.values().collect(), Value::Array(a) => a.iter().collect(), _ => vec![] };
                let e = lists.into_iter().filter_map(Value::as_array).flatten().find(|e| text(&e["id"]) == id)?;
                let ext = Some(text(&e["container_extension"])).filter(|x| !x.is_empty()).unwrap_or_else(|| "mkv".into());
                Some((format!("{}/series/{}/{}/{id}.{ext}", l.url, l.user, l.pass), agent))
            }
            _ => None,
        }
    }

    /// Idle detection work: while nothing is playing, fingerprint head/tail audio for episodes of
    /// shows in Continue Watching / the Watchlist so ranges are ready before anyone presses play.
    /// One episode at a time, only when the provider reports no stream open (its one connection is
    /// never contended), and prints are cached so each episode costs this once.
    fn idle_skips(self: &Arc<Self>, core: &Arc<Core>) {
        if self.skips_busy.swap(true, Ordering::SeqCst) { return; }
        let (api, core) = (self.clone(), core.clone());
        std::thread::spawn(move || {
            for show_id in api.idle_targets(&core) {
                if !api.idle_show(&core, show_id) { break; }
                // Pace the pass: fetching + classifying is real CPU/network work in this process;
                // without gaps it starves the UI whenever nothing is playing.
                std::thread::sleep(Duration::from_secs(10));
            }
            api.skips_busy.store(false, Ordering::SeqCst);
        });
    }

    fn idle_targets(&self, core: &Core) -> Vec<i64> {
        let Some(ix) = self.index() else { return Vec::new() };
        // Most-recently-watched shows first: they are the ones whose next episodes are about to play.
        let mut by_recency: Vec<(i64, i64)> = Vec::new();
        for (k, v) in self.positions(core) {
            if meaningful(&v) {
                if let Some(id) = tmdb_of_ep_key(&ix, &k) {
                    let t = v["t"].as_i64().unwrap_or(0);
                    match by_recency.iter_mut().find(|(x, _)| *x == id) {
                        Some(slot) => slot.1 = slot.1.max(t),
                        None => by_recency.push((id, t)),
                    }
                }
            }
        }
        by_recency.sort_by_key(|&(_, t)| -t);
        let mut ids: Vec<i64> = by_recency.into_iter().map(|(id, _)| id).collect();
        let activity = self.activity(core, &ix, SourcePolicy::default());
        for card in self.watchlist(core, &ix, &activity) {
            if card["show"] == true {
                if let Some(id) = card["tmdb"].as_i64() {
                    if !ids.contains(&id) { ids.push(id); }
                }
            }
        }
        ids.truncate(6);
        ids
    }

    /// Fingerprints the first episode of a show still missing prints or a completed model
    /// classification (and its ±2 neighbours), then detects. Prints completeness and model
    /// completion are tracked separately per segment: an interrupted pass (head saved, tail
    /// aborted; prints saved, model not yet classified) resumes fetching only what is missing
    /// instead of refetching whole episodes — and a short episode's complete prints, judged
    /// against its own length, are not refetched forever under absolute thresholds.
    /// False: the provider is busy — the pass stops and retries on a later trigger.
    fn idle_show(self: &Arc<Self>, core: &Core, tmdb_id: i64) -> bool {
        let Some(ix) = self.index() else { return true };
        let Some(c) = Self::preferred_show(&ix, tmdb_id, SourcePolicy::default()) else { return true };
        let login = &ix.logins[c.login];
        let source = crate::provider::source_key("XTREAM", &login.url, &login.user);
        if !core.provider.idle_ok(&source) { return false; }
        let episodes = self.provider_episodes(core, &ix, c.login, &c.series, &self.positions(core));
        let cache = self.dir.join("fingerprints-provider");
        // Partial prints (a tap that only caught the tail, say) are not done: both ends are needed.
        let needs_prints = |e: &Value| e["mediaKey"].as_str().is_some_and(|k| {
            match crate::skips::read_prints(&cache, &print_id(k)) {
                Some(p) => {
                    let d = if p.duration > 0.0 { p.duration } else { e["probe"]["duration"].as_f64().unwrap_or(0.0) };
                    !(head_prints_complete(&p, d) && tail_prints_complete(&p, d))
                }
                None => true,
            }
        });
        let needs = |e: &Value| needs_prints(e) || e["mediaKey"].as_str().is_some_and(|k| {
            let (h, t) = self.model_needed(&core.link, k);
            h || t
        });
        // Window around the latest meaningful position first (the episode being watched and its
        // neighbours — the next episode's detection depends on these), then the earliest gap.
        let latest = episodes.iter().enumerate()
            .filter(|(_, e)| meaningful(&e["position"]))
            .max_by_key(|(_, e)| e["position"]["t"].as_i64().unwrap_or(0))
            .map(|(i, _)| i);
        let horizon = latest.map(|i| i.saturating_sub(2)).unwrap_or(0);
        let Some(i) = (horizon..episodes.len()).find(|&j| needs(&episodes[j]))
            .or_else(|| episodes.iter().position(|e| needs(e))) else { return true };
        let mut fingerprinted = false;
        for j in i.saturating_sub(2)..(i + 3).min(episodes.len()) {
            if needs(&episodes[j]) {
                if !core.provider.idle_ok(&source) { return false; }
                match self.idle_episode(core, &ix, &episodes[j], &source) {
                    None => return false,
                    Some(worked) => fingerprinted |= worked,
                }
                // Pace: each episode is several provider fetches plus in-process classification.
                std::thread::sleep(Duration::from_secs(4));
            }
        }
        if fingerprinted {
            if let Some(key) = episodes[i]["mediaKey"].as_str() { self.detect_skips(core, &ix, key); }
            if let Some(l) = latest {
                if l != i {
                    if let Some(key) = episodes[l]["mediaKey"].as_str() { self.detect_skips(core, &ix, key); }
                }
            }
        }
        true
    }

    /// The widest PCM segment classified for a key/field so far, if any.
    fn model_seg(&self, key: &str, head: bool) -> Option<ModelSeg> {
        self.model_segs.lock().unwrap().get(&(key.to_string(), head)).cloned()
    }

    /// Records a classified segment's coverage (the widest single segment wins; a complete
    /// segment is never replaced by an incomplete one). Persisted locally beside skips.json so
    /// restarts keep the distinction between complete classifications and partial ones.
    fn record_model_seg(&self, key: &str, head: bool, from: f64, end: f64, complete: bool) {
        let mut map = self.model_segs.lock().unwrap();
        let changed = match map.get_mut(&(key.to_string(), head)) {
            None => { map.insert((key.to_string(), head), ModelSeg { from, end, complete }); true }
            Some(old) => {
                if old.complete && !complete { false }
                else if complete && !old.complete { *old = ModelSeg { from, end, complete }; true }
                else if end - from > old.end - old.from + 1.0 { *old = ModelSeg { from, end, complete }; true }
                else { false }
            }
        };
        if !changed { return; }
        let arr: Vec<Value> = map.iter().map(|((k, h), s)| json!({ "key": k, "head": h, "from": s.from, "end": s.end, "complete": s.complete })).collect();
        let tmp = self.dir.join("model-segments.json.tmp");
        if std::fs::write(&tmp, Value::Array(arr).to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, self.dir.join("model-segments.json"));
        }
    }

    /// (head, tail) model classification still needed for a key: not covered by a fingerprint
    /// range (which outranks the model and needs no classifier pass) and not settled by a
    /// complete segment classification.
    fn model_needed(&self, link: &Arc<crate::link::Link>, key: &str) -> (bool, bool) {
        let cur = self.raw_ranges(link, key);
        let mut needed = (true, true);
        if let Some(c) = &cur {
            let covered = |field: &str, srcf: &str| range_of(&c[field]).is_some()
                && c.get(srcf).and_then(Value::as_str).or_else(|| c.get("src").and_then(Value::as_str)) != Some("model");
            if covered("intro", "introSrc") { needed.0 = false; }
            if covered("credits", "creditsSrc") { needed.1 = false; }
        }
        if self.model_seg(key, true).map_or(false, |s| s.complete) { needed.0 = false; }
        if self.model_seg(key, false).map_or(false, |s| s.complete) { needed.1 = false; }
        let queue = self.pcm_queue.lock().unwrap();
        let active = self.pcm_active.lock().unwrap();
        for head in [true, false] {
            let pending = queue.iter().any(|j| j.key == key && j.head == head)
                || active.as_ref().is_some_and(|(k, h)| k == key && *h == head);
            if pending || queue.len() >= 4 {
                if head { needed.0 = false; } else { needed.1 = false; }
            }
        }
        needed
    }

    /// Rebuilds a modelled field's reference frames from the prints now stored, when they cover
    /// the range more fully than the frames captured when the proposal was made (prints read at
    /// proposal time may since have grown; the range itself is unchanged and fingerprint ranges
    /// are never touched — detection supplies their frames).
    fn refresh_model_refs(&self, link: &Arc<crate::link::Link>, key: &str, head: bool) {
        let Some(cur) = self.raw_ranges(link, key) else { return };
        let (field, pfield, srcf) = if head { ("intro", "introPrints", "introSrc") } else { ("credits", "creditsPrints", "creditsSrc") };
        let Some(range) = range_of(&cur[field]) else { return };
        if cur.get(srcf).and_then(Value::as_str).or_else(|| cur.get("src").and_then(Value::as_str)) != Some("model") { return; }
        let cur_len = cur.get(pfield).and_then(Value::as_array).map_or(0, |a| a.len());
        let Some(prints) = crate::skips::read_prints(&self.dir.join("fingerprints-provider"), &print_id(key)) else { return };
        let refs = if head {
            range_refs(Some(range), 0.0, &prints.head, 1406)
        } else {
            range_refs(Some(range), prints.tail_from, &prints.tail, 1875)
        };
        if refs.len() <= cur_len { return; }
        let refs_of = |f: &str| cur.get(f).and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(|n| n.as_u64().and_then(|u| u32::try_from(u).ok())).collect());
        let (intro_refs, credits_refs) = if head { (refs, refs_of("creditsPrints")) } else { (refs_of("introPrints"), refs) };
        self.store_skips(link, key, range_of(&cur["intro"]), range_of(&cur["credits"]), intro_refs, credits_refs,
            cur.get("introSrc").and_then(Value::as_str).or_else(|| cur.get("src").and_then(Value::as_str)),
            cur.get("creditsSrc").and_then(Value::as_str).or_else(|| cur.get("src").and_then(Value::as_str)));
    }

    /// One idle episode: fetches each segment still missing prints and/or a completed model
    /// classification (head and tail independently), merging prints as each segment lands so an
    /// interruption keeps finished work. Model PCM is queued to the single classifier worker
    /// (never classified synchronously here, where it would compete with playback). Returns
    /// None when the provider went busy mid-episode (pass stops), else whether prints arrived.
    fn idle_episode(self: &Arc<Self>, core: &Core, ix: &Index, ep: &Value, source: &str) -> Option<bool> {
        let Some(key) = ep["mediaKey"].as_str() else { return Some(false) };
        let Some((input, agent)) = self.source(core, ix, key) else { return Some(false) };
        let Some(probe) = self.probe(core, ix, key) else { return Some(false) };
        let duration = probe["duration"].as_f64().unwrap_or(0.0);
        if duration <= 0.0 { return Some(false); }
        let cache = self.dir.join("fingerprints-provider");
        let prints_now = crate::skips::read_prints(&cache, &print_id(key));
        let (head_p, tail_p) = match &prints_now {
            Some(p) => (!head_prints_complete(p, duration), !tail_prints_complete(p, duration)),
            None => (true, true),
        };
        let (head_m, tail_m) = self.model_needed(&core.link, key);
        let ua = agent.as_deref().unwrap_or("").to_string();
        let mut worked = false;
        // Re-checked between segments: playback may have started during a fetch (the fetch
        // itself also aborts on note_playback). Unfinished segments are retried next pass.
        if head_p || head_m {
            worked |= self.idle_segment(core, source, &input, &ua, key, duration, 0.0, expected_head_len(duration), true, head_p, head_m, prints_now.as_ref())?;
        }
        if tail_p || tail_m {
            worked |= self.idle_segment(core, source, &input, &ua, key, duration, duration - expected_tail_len(duration), expected_tail_len(duration), false, tail_p, tail_m, prints_now.as_ref())?;
        }
        Some(worked)
    }

    /// One head/tail segment of the idle pass. When both prints and model PCM are missing they
    /// come from a single decode (`segment_ua`, falling back to the separate decodes); when only
    /// one is missing, only that rate is fetched — no needless redownloads of a range whose
    /// prints (or classification) already landed. Prints are merged into stored coverage, never
    /// blindly overwritten. None: provider busy.
    fn idle_segment(self: &Arc<Self>, core: &Core, source: &str, input: &str, ua: &str, key: &str, duration: f64, from: f64, len: f64, head: bool, need_prints: bool, need_model: bool, existing: Option<&crate::skips::Prints>) -> Option<bool> {
        if crate::skips::playback_wanted() || !core.provider.idle_ok(source) { return None; }
        let need_model = need_model && self.pcm_queue.lock().unwrap().len() < 4;
        let path = std::path::Path::new(input);
        let cache = self.dir.join("fingerprints-provider");
        let pid = print_id(key);
        let tail_from_existing = existing.map_or(duration - expected_tail_len(duration), |p| p.tail_from);
        let save = |prints: Vec<u32>| {
            let inc = if head {
                crate::skips::Prints { duration, head: prints, tail_from: tail_from_existing, tail: Vec::new() }
            } else {
                crate::skips::Prints { duration, head: Vec::new(), tail_from: from, tail: prints }
            };
            crate::skips::merge_and_save_prints(&cache, &pid, &inc);
        };
        let mut worked = false;
        if need_prints && need_model {
            match crate::skips::segment_ua(path, from, len, ua) {
                Some((prints, samples)) => {
                    worked = true;
                    save(prints);
                    eprintln!("api: idle fingerprints {key}");
                    if core.provider.idle_ok(source) {
                        self.enqueue_pcm(PcmJob { link: core.link.clone(), key: key.to_string(), duration, head, from, samples, idle: true });
                    }
                }
                None if core.provider.idle_ok(source) => {
                    if let Some(prints) = crate::skips::fingerprint_ua(path, from, len, ua) {
                        worked = true;
                        save(prints);
                    }
                    if core.provider.idle_ok(source) {
                        if let Some(samples) = crate::skips::pcm_ua(path, from, len, ua) {
                            self.enqueue_pcm(PcmJob { link: core.link.clone(), key: key.to_string(), duration, head, from, samples, idle: true });
                        }
                    }
                }
                None => {}
            }
        } else if need_prints {
            if let Some(prints) = crate::skips::fingerprint_ua(path, from, len, ua) {
                worked = true;
                save(prints);
                eprintln!("api: idle fingerprints {key}");
            }
        } else if need_model {
            if let Some(samples) = crate::skips::pcm_ua(path, from, len, ua) {
                self.enqueue_pcm(PcmJob { link: core.link.clone(), key: key.to_string(), duration, head, from, samples, idle: true });
            }
        }
        if !core.provider.idle_ok(source) { return None; }
        Some(worked)
    }

    fn raw_ranges(&self, link: &crate::link::Link, key: &str) -> Option<Value> {
        let local = self.skips.lock().unwrap().get(key).cloned();
        let remote = link.shared("sk", key);
        match (local, remote) {
            (Some(l), Some(r)) => Some(crate::link::merge_skips_values(Some(&l), Some("1"), &r, "0")),
            (Some(l), None) => Some(l),
            (None, Some(r)) => Some(r),
            (None, None) => None,
        }
    }

    /// Fingerprint-detected ranges for a media key: this core's own detection first, then the
    /// account's shared "sk" record. Chapters (in the probe) still win over these. When this
    /// episode has none yet, a neighbour's reference frames are offered (ranges stay null: the
    /// intro sits at a different offset in this episode, but the audio is the same) so a playing
    /// client can live-match them against its own decoded audio.
    fn stored_ranges(&self, core: &Core, key: &str) -> Value {
        let nulls = |intro_refs: Value, credits_refs: Value| json!({
            "intro": Value::Null, "credits": Value::Null,
            "introPrints": intro_refs, "creditsPrints": credits_refs,
        });
        if let Some(src) = self.raw_ranges(&core.link, key) {
            return json!({
                "intro": src["intro"].clone(),
                "credits": src["credits"].clone(),
                "introPrints": src["introPrints"].clone(),
                "creditsPrints": src["creditsPrints"].clone(),
            });
        }
        if let Some(ix) = self.index() {
            if let Some(neighbours) = self.neighbour_keys(core, &ix, key) {
                for nk in neighbours {
                    if let Some(src) = self.raw_ranges(&core.link, &nk) {
                        let empty = Value::Array(vec![]);
                        let irefs = src["introPrints"].clone();
                        let crefs = src["creditsPrints"].clone();
                        if !irefs.as_array().is_some_and(|a| a.is_empty()) || !crefs.as_array().is_some_and(|a| a.is_empty()) {
                            return nulls(if irefs.is_null() { empty.clone() } else { irefs }, if crefs.is_null() { empty } else { crefs });
                        }
                    }
                }
            }
        }
        nulls(Value::Array(vec![]), Value::Array(vec![]))
    }

    /// Partial model candidates are offered only to the playing client, and can disappear if
    /// a later, wider segment finds no qualifying range. Probes and neighbour references use
    /// the persistent ranges exclusively.
    fn live_ranges(&self, core: &Core, key: &str) -> Value {
        let mut ranges = self.stored_ranges(core, key);
        let partial = self.model_partial.lock().unwrap();
        for (head, field, flag) in [(true, "intro", "introProvisional"), (false, "credits", "creditsProvisional")] {
            if ranges[field].is_null() {
                if let Some(range) = partial.get(&(key.to_string(), head)) {
                    ranges[field] = json!(range);
                    ranges[flag] = json!(true);
                }
            }
        }
        ranges
    }

    /// The ±2 neighbouring episode keys of a provider episode key, in series order.
    fn neighbour_keys(&self, core: &Core, ix: &Index, target: &str) -> Option<Vec<String>> {
        let rest = target.strip_prefix("ep|")?;
        let (uid, series_ep) = rest.split_once('|')?;
        let (series, _) = series_ep.split_once('/')?;
        let login = ix.logins.iter().position(|l| l.uid == uid)?;
        let episodes = self.provider_episodes(core, ix, login, series, &serde_json::Map::new());
        let i = episodes.iter().position(|e| e["mediaKey"].as_str() == Some(target))?;
        Some((i.saturating_sub(2)..(i + 3).min(episodes.len())).filter(|&j| j != i)
            .filter_map(|j| episodes[j]["mediaKey"].as_str().map(str::to_string)).collect())
    }

    fn overlay_skips(&self, core: &Core, key: &str, v: &mut Value) {
        let ranges = self.stored_ranges(core, key);
        if v["intro"].is_null() { v["intro"] = ranges["intro"].clone(); }
        if v["credits"].is_null() { v["credits"] = ranges["credits"].clone(); }
    }

    /// Prints a client sends from audio it decoded during playback ({key, duration, head?, tail?}).
    /// Stored, then compared with neighbouring episodes of the same show; nothing is fetched.
    fn ingest_prints(&self, core: &Core, body: Option<&[u8]>) -> (u16, Value) {
        let err = |e: &str| (400, json!({ "error": e }));
        let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else { return err("expected prints"); };
        let Some(key) = v["key"].as_str().filter(|k| !k.is_empty()) else { return err("expected a media key"); };
        let duration = v["duration"].as_f64().unwrap_or(0.0);
        let prints_of = |o: &Value| -> Vec<u32> {
            o.as_array().map(|a| a.iter().filter_map(|n| n.as_u64().and_then(|u| u32::try_from(u).ok())).collect()).unwrap_or_default()
        };
        let mut head = prints_of(&v["head"]["prints"]);
        // A head captured from a small offset (resumed near the start, seeked to 0:10, a first
        // frame whose pts is a few seconds in) is aligned to the episode timeline with leading
        // zero frames (0 = silent, never matches), instead of poisoning neighbour comparisons.
        let head_from = v["head"]["from"].as_f64().unwrap_or(0.0);
        if !head.is_empty() && head_from > 0.0 {
            let pad = (head_from / crate::skips::STEP).round() as usize;
            if pad <= 4687 {
                let mut padded = vec![0u32; pad];
                padded.append(&mut head);
                head = padded;
            } else {
                head.clear();
            }
        }
        let tail = prints_of(&v["tail"]["prints"]);
        if head.len() > 6000 || tail.len() > 3000 { return err("prints too large"); }
        if head.is_empty() && tail.is_empty() { return err("no prints"); }
        let cache = self.dir.join("fingerprints-provider");
        let pid = print_id(key);
        // Snapshot only for defaults an older client may omit (duration, tail offset). The merge
        // itself re-reads under the prints lock in `merge_and_save_prints`, so a concurrent idle
        // fetch landing in between retains the wider coverage of both instead of one overwriting
        // the other — and a short tap no longer replaces longer stored prints wholesale: heads
        // union by timeline index, tails by their `tail_from` alignment (see skips::merge_prints).
        let prev = crate::skips::read_prints(&cache, &pid);
        let duration = if duration > 0.0 { duration } else { prev.as_ref().map_or(0.0, |p| p.duration) };
        let tail_from = v["tail"]["from"].as_f64().unwrap_or_else(|| prev.as_ref().map_or((duration - 360.0).max(0.0), |p| p.tail_from));
        let prints = crate::skips::Prints { duration, head, tail_from, tail };
        if crate::skips::merge_and_save_prints(&cache, &pid, &prints).is_none() {
            return (500, json!({ "error": "couldn't store the prints" }));
        }
        if let Some(ix) = self.index() { self.detect_skips(core, &ix, key); }
        // Prints just grew: a modelled range's reference frames may now cover it more fully.
        self.refresh_model_refs(&core.link, key, true);
        self.refresh_model_refs(&core.link, key, false);
        (200, json!({ "ok": true }))
    }

    /// Ensures the single classifier worker is running and queues a job. Dedupe preserves the
    /// wider coverage: a job whose segment is already covered by a queued one (same key/field)
    /// is dropped, a queued job fully covered by the new one is replaced, and partially
    /// overlapping jobs are both kept — a short flush segment can no longer evict a longer
    /// pending classification (the previous `retain` dropped any same key/field job unseen).
    fn enqueue_pcm(self: &Arc<Self>, job: PcmJob) -> bool {
        if !self.pcm_started.swap(true, Ordering::SeqCst) {
            let api = self.clone();
            std::thread::Builder::new().name("jasktv-skips-pcm".into()).spawn(move || loop {
                let job = {
                    let mut q = api.pcm_queue.lock().unwrap();
                    while q.is_empty() { q = api.pcm_ready.wait(q).unwrap(); }
                    let job = q.pop_front().unwrap();
                    *api.pcm_active.lock().unwrap() = Some((job.key.clone(), job.head));
                    job
                };
                api.classify_pcm(job.link, job.key, job.duration, job.head, job.from, job.samples, job.idle);
                *api.pcm_active.lock().unwrap() = None;
            }).ok();
        }
        let covers = |a_from: f64, a_end: f64, b_from: f64, b_end: f64| a_from <= b_from + 1.0 && a_end >= b_end - 1.0;
        let end_of = |from: f64, samples: &[f32]| from + samples.len() as f64 / 32000.0;
        let (from, end) = (job.from, end_of(job.from, &job.samples));
        let mut q = self.pcm_queue.lock().unwrap();
        if q.iter().any(|j| j.key == job.key && j.head == job.head && covers(j.from, end_of(j.from, &j.samples), from, end)) { return true; }
        q.retain(|j| !(j.key == job.key && j.head == job.head && covers(from, end, j.from, end_of(j.from, &j.samples))));
        if q.len() >= 4 {
            if job.idle { return false; }
            // Playback captures are expensive to reproduce. Drop queued idle work first;
            // an interrupted idle pass will reconsider the missing segment.
            let Some(i) = q.iter().position(|j| j.idle) else { return false; };
            q.remove(i);
        }
        q.push_back(job);
        self.pcm_ready.notify_one();
        true
    }

    /// A tap segment's 32 kHz PCM (gzipped s16le body; ?k=&duration=&kind=head|tail&from=): queued
    /// for a single background classifier worker so inference never crowds out playback or spikes RAM.
    pub(crate) fn ingest_pcm(self: &Arc<Self>, core: &Core, query: &HashMap<String, String>, body: &[u8]) -> (u16, Value) {
        let err = |e: &str| (400, json!({ "error": e }));
        let Some(key) = query.get("k").filter(|k| !k.is_empty()) else { return err("expected k"); };
        let duration = query.get("duration").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        let head = query.get("kind").is_none_or(|s| s == "head");
        let from = query.get("from").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        let mut raw = Vec::new();
        {
            use std::io::Read as _;
            let mut dec = flate2::read::GzDecoder::new(body);
            if dec.by_ref().take(64 << 20).read_to_end(&mut raw).is_err() { return err("couldn't unpack the audio"); }
        }
        let samples: Vec<f32> = raw.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
        if samples.len() < 30 * 32000 { return err("segment too short"); }
        if !self.enqueue_pcm(PcmJob { link: core.link.clone(), key: key.clone(), duration, head, from, samples, idle: false }) {
            return (429, json!({ "error": "classifier queue full" }));
        }
        (200, json!({ "ok": true }))
    }

    /// Embedding scores over one segment -> candidate range -> stored (per-field, under any
    /// fingerprint range; provenance "model" so it can never downgrade one on sync).
    ///
    /// A fingerprint range (or legacy unmarked) always settles the field. A model range settles
    /// it only when the segment that produced it was complete (`segment_complete`): proposals
    /// from partial coverage — a 30 s flush, an incremental 120 s upload — are stored so clients
    /// see a range early, but a later wider or complete segment reclassifies and refines them
    /// instead of being turned away by their mere existence. Ranges cut off by the edge of the
    /// captured audio (head range reaching the segment end, tail range reaching its start) are
    /// not stored at all: their true extent is outside what was classified. Idle-origin jobs
    /// abort before inference when playback is wanted, leaving the segment unrecorded so the
    /// idle pass retries it later; client-tap jobs are paced by `embed_windows` as before.
    fn classify_pcm(&self, link: Arc<crate::link::Link>, key: String, duration: f64, head: bool, from: f64, samples: Vec<f32>, idle: bool) {
        let seg_end = from + samples.len() as f64 / 32000.0;
        let complete_seg = segment_complete(head, from, seg_end, duration);
        if let Some(prev) = self.model_seg(&key, head) {
            if prev.complete {
                self.refresh_model_refs(&link, &key, head);
                return;
            }
            if !complete_seg && from >= prev.from - 1.0 && seg_end <= prev.end + 1.0 { return; }
        }
        if let Some(cur) = self.raw_ranges(&link, &key) {
            let (field, srcf) = if head { ("intro", "introSrc") } else { ("credits", "creditsSrc") };
            if range_of(&cur[field]).is_some() {
                let src = cur.get(srcf).and_then(Value::as_str).or_else(|| cur.get("src").and_then(Value::as_str));
                if src != Some("model") { return; }
                match self.model_seg(&key, head) {
                    Some(prev) if prev.complete => {
                        self.refresh_model_refs(&link, &key, head);
                        return;
                    }
                    Some(prev) => {
                        let inside = from >= prev.from - 1.0 && seg_end <= prev.end + 1.0;
                        let wider = seg_end - from > prev.end - prev.from + 1.0 || complete_seg;
                        if inside || !wider { return; }
                    }
                    // Proposal predates segment tracking (older core or device): only a complete
                    // segment may replace it; anything partial leaves it (and refreshes its refs).
                    None if !complete_seg => {
                        self.refresh_model_refs(&link, &key, head);
                        return;
                    }
                    None => {}
                }
            }
        }
        if idle && crate::skips::playback_wanted() { return; }
        let mel = crate::skips::efficientat_mel(&samples);
        drop(samples);
        if idle && crate::skips::playback_wanted() { return; }
        let embs = crate::skips::embed_windows(&mel, 500, 200);
        if embs.is_empty() { return; }
        let scores: Vec<f32> = embs.iter().map(crate::skips::classify_embedding).collect();
        let smooth: Vec<f32> = (0..scores.len()).map(|i| {
            let (a, b) = (i.saturating_sub(2), (i + 3).min(scores.len()));
            scores[a..b].iter().sum::<f32>() / (b - a) as f32
        }).collect();
        let max_len = if head { 330.0 } else { 900.0 };
        let mut found: Option<[f64; 2]> = None;
        let mut i = 0;
        while i < smooth.len() {
            if smooth[i] < 0.65 { i += 1; continue; }
            let mut j = i;
            while j < smooth.len() && smooth[j] >= 0.5 { j += 1; }
            if j - i >= 8 {
                let (mut a, mut b) = (i, j);
                while a > 0 && smooth[a - 1] >= 0.5 { a -= 1; }
                let mut cand = [from + a as f64 * 2.0, from + (b - 1) as f64 * 2.0 + 5.0];
                if cand[0] < 3.0 { cand[0] = 0.0; }
                if !head && duration > 0.0 && duration - cand[1] < 15.0 { cand[1] = duration; }
                cand = [(cand[0] * 10.0).round() / 10.0, (cand[1] * 10.0).round() / 10.0];
                if cand[1] - cand[0] <= max_len {
                    // Longest qualifying run wins for both: a real title/credits song outlasts
                    // incidental score stings before/after it.
                    if found.is_none_or(|f| cand[1] - cand[0] > f[1] - f[0]) { found = Some(cand); }
                }
            }
            i = j.max(i + 1);
        }
        // This segment has now been classified conclusively for its coverage, candidate or not:
        // record it so later jobs, and the idle pass's separate model-completion check, know
        // exactly what was covered and whether it was complete.
        self.record_model_seg(&key, head, from, seg_end, complete_seg);
        {
            let mut partial = self.model_partial.lock().unwrap();
            let id = (key.clone(), head);
            if !complete_seg {
                if let Some(cand) = found.filter(|c| if head { c[1] < seg_end - 10.0 } else { c[0] > from + 10.0 && c[1] < seg_end - 10.0 }) {
                    partial.insert(id, cand);
                } else { partial.remove(&id); }
                return;
            }
            partial.remove(&id);
        }
        let Some(cand) = found else { return };
        let prints = crate::skips::read_prints(&self.dir.join("fingerprints-provider"), &print_id(&key));
        let (intro, credits, intro_refs, credits_refs, intro_src, credits_src) = if head {
            let refs = prints.as_ref().map(|p| range_refs(Some(cand), 0.0, &p.head, 1406)).unwrap_or_default();
            (Some(cand), None, refs, Vec::new(), Some("model"), None)
        } else {
            let refs = prints.as_ref().map(|p| range_refs(Some(cand), p.tail_from, &p.tail, 1875)).unwrap_or_default();
            (None, Some(cand), Vec::new(), refs, None, Some("model"))
        };
        eprintln!("api: model proposed {} for {key}: {cand:?}", if head { "intro" } else { "credits" });
        self.store_skips(&link, &key, intro, credits, intro_refs, credits_refs, intro_src, credits_src);
    }

    /// Intro/credits for provider episodes around the one whose prints just arrived, from their
    /// prints and neighbours' (±2), as the own-library scan does: shared stretches compared, then
    /// picked by agreement. Neighbours are re-detected too, so ranges land on episodes whose own
    /// prints arrived before they had anyone to compare with. The picked stretch's own frames ride
    /// along as references a playing client can live-match.
    fn detect_skips(&self, core: &Core, ix: &Index, target: &str) {
        let Some(rest) = target.strip_prefix("ep|") else { return };
        let Some((uid, series_ep)) = rest.split_once('|') else { return };
        let Some((series, _)) = series_ep.split_once('/') else { return };
        let Some(login) = ix.logins.iter().position(|l| l.uid == uid) else { return };
        let episodes = self.provider_episodes(core, ix, login, series, &serde_json::Map::new());
        let Some(i) = episodes.iter().position(|e| e["mediaKey"].as_str() == Some(target)) else { return };
        let cache = self.dir.join("fingerprints-provider");
        let load = |e: &Value| e["mediaKey"].as_str().and_then(|k| crate::skips::read_prints(&cache, &print_id(k)));
        let ref_frames = |range: Option<[f64; 2]>, from: f64, prints: &[u32], max_frames: usize| -> Vec<u32> {
            let Some(r) = range else { return Vec::new() };
            let a = (((r[0] - from) / crate::skips::STEP).floor()).max(0.0) as usize;
            let b = (((r[1] - from) / crate::skips::STEP).ceil()).max(0.0) as usize;
            if a >= prints.len() { return Vec::new(); }
            prints[a..b.min(prints.len()).min(a + max_frames)].to_vec()
        };
        for j in i.saturating_sub(2)..(i + 3).min(episodes.len()) {
            let Some(mine) = load(&episodes[j]) else { continue };
            let (mut intros, mut credits, mut compared) = (Vec::new(), Vec::new(), 0usize);
            for k in j.saturating_sub(2)..(j + 3).min(episodes.len()) {
                if k == j { continue; }
                let Some(other) = load(&episodes[k]) else { continue };
                compared += 1;
                let pair = crate::skips::compare(&mine, &other);
                intros.extend(pair.0);
                credits.extend(pair.2);
            }
            if compared == 0 {
                // No neighbours fingerprinted yet: the same theme often opens and closes the episode,
                // so match this episode's head against its own tail (exact audio, no heuristics).
                let frames = |s: f64| (s / crate::skips::STEP).round() as usize;
                if let Some((i2, j2, n)) = crate::skips::shared(&mine.head, &mine.tail, frames(20.0), frames(330.0)) {
                    let at = |from: f64, i: usize, dur: f64| -> [f64; 2] {
                        let (mut s, mut e) = (from + i as f64 * crate::skips::STEP, from + (i + n) as f64 * crate::skips::STEP);
                        if s < 3.0 { s = 0.0; }
                        if dur - e < 15.0 { e = dur; }
                        [(s * 10.0).round() / 10.0, (e * 10.0).round() / 10.0]
                    };
                    intros.push(at(0.0, i2, mine.duration));
                    credits.push(at(mine.tail_from, j2, mine.duration));
                    compared = 1;
                }
            }
            let (intro, credits) = (crate::skips::pick(&intros, compared), crate::skips::pick(&credits, compared));
            if intro.is_none() && credits.is_none() { continue; }
            let Some(key) = episodes[j]["mediaKey"].as_str() else { continue };
            let intro_refs = ref_frames(intro, 0.0, &mine.head, 1406);
            let credits_refs = ref_frames(credits, mine.tail_from, &mine.tail, 1875);
            self.store_skips(&core.link, key, intro, credits, intro_refs, credits_refs, intro.map(|_| "fp"), credits.map(|_| "fp"));
        }
    }

    fn store_skips(&self, link: &Arc<crate::link::Link>, key: &str, intro: Option<[f64; 2]>, credits: Option<[f64; 2]>, intro_refs: Vec<u32>, credits_refs: Vec<u32>, intro_src: Option<&str>, credits_src: Option<&str>) {
        let src = match (intro_src, credits_src) {
            (Some("fp"), _) | (_, Some("fp")) => Some("fp"),
            (Some("model"), _) | (_, Some("model")) => Some("model"),
            _ => None,
        };
        let incoming = json!({
            "intro": intro, "credits": credits,
            "introPrints": intro_refs, "creditsPrints": credits_refs,
            "introSrc": intro_src, "creditsSrc": credits_src,
            "src": src,
        });
        // The remote snapshot is taken under the same lock as the merge-and-persist below, so a
        // synced "sk" record landing concurrently cannot be overwritten locally by a merge that
        // was computed from the stale snapshot taken before the lock.
        let merged = {
            let mut m = self.skips.lock().unwrap();
            let remote = link.shared("sk", key);
            let existing = match (m.get(key), remote.as_ref()) {
                (Some(l), Some(r)) => Some(crate::link::merge_skips_values(Some(l), Some("1"), r, "0")),
                (Some(l), None) => Some(l.clone()),
                (None, Some(r)) => Some(r.clone()),
                (None, None) => None,
            };
            let merged = crate::link::merge_skips_values(existing.as_ref(), Some("0"), &incoming, "1");
            if existing.as_ref() == Some(&merged) { return; }
            m.insert(key.to_string(), merged.clone());
            let tmp = self.dir.join("skips.json.tmp");
            if std::fs::write(&tmp, Value::Object(m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).to_string()).is_ok() {
                let _ = std::fs::rename(&tmp, self.dir.join("skips.json"));
            }
            merged
        };
        eprintln!("api: skips {key}: intro {} credits {}", merged["intro"], merged["credits"]);
        if link.identity().is_some() {
            let (link, key) = (link.clone(), key.to_string());
            std::thread::spawn(move || {
                if let Err(e) = link.put_record("sk", &key, merged) { eprintln!("api: skips record not synced: {e}"); }
            });
        }
    }

    /// A media key's length and codecs, from ffprobe (once per key).
    fn probe(&self, core: &Core, ix: &Index, key: &str) -> Option<Value> {
        if let Some(v) = self.probes.lock().unwrap().get(key) {
            let mut v = v.clone();
            self.overlay_skips(core, key, &mut v);
            return Some(v);
        }
        let (input, agent) = self.source(core, ix, key)?;
        let (_, ffprobe) = crate::skips::tools()?;
        let mut c = std::process::Command::new(ffprobe);
        c.args(["-v", "error", "-show_entries", "format=duration,size,bit_rate:stream=codec_type,codec_name,profile,width,height,color_transfer,channels,channel_layout:stream_tags=language:chapter=start_time,end_time:chapter_tags=title", "-of", "json"]);
        if let Some(a) = &agent { c.args(["-user_agent", a]); }
        c.arg(&input).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        no_window(&mut c);
        let out: Value = serde_json::from_slice(&c.output().ok()?.stdout).ok()?;
        let streams = out["streams"].as_array().cloned().unwrap_or_default();
        let first = |kind: &str| streams.iter().find(|s| s["codec_type"] == kind).cloned().unwrap_or(Value::Null);
        let (v, a) = (first("video"), first("audio"));
        let duration: f64 = out["format"]["duration"].as_str().and_then(|d| d.parse().ok())?;
        // HDR from the transfer curve: PQ is HDR10 (or Dolby Vision's base layer), HLG is broadcast HDR.
        let hdr = match v["color_transfer"].as_str() { Some("smpte2084") => Some("HDR10"), Some("arib-std-b67") => Some("HLG"), _ => None };
        let num = |x: &Value| x.as_str().and_then(|s| s.parse::<f64>().ok()).or(x.as_f64());
        let languages: Vec<Value> = streams.iter().filter(|s| s["codec_type"] == "audio").filter_map(|s| s["tags"]["language"].as_str().map(|l| json!(l))).collect();
        let chapters = out["chapters"].as_array().into_iter().flatten().filter_map(|c| Some((
            num(&c["start_time"])?, num(&c["end_time"])?, c["tags"]["title"].as_str().unwrap_or("").to_string()
        ))).collect();
        let (intro, credits) = crate::chapter_skips(duration, chapters);
        if intro.is_some() || credits.is_some() {
            eprintln!("api: probe {key}: intro {intro:?} credits {credits:?}");
        }
        let probe = json!({ "duration": duration, "intro": intro, "credits": credits, "video": v["codec_name"], "audio": a["codec_name"], "width": v["width"], "height": v["height"],
            "hdr": hdr, "channels": a["channels"], "layout": a["channel_layout"], "languages": languages,
            "size": num(&out["format"]["size"]), "bitrate": num(&out["format"]["bit_rate"]) });
        self.probes.lock().unwrap().insert(key.to_string(), probe.clone());
        let mut out = probe;
        self.overlay_skips(core, key, &mut out);
        Some(out)
    }

    /// The URL a provider URL redirects to (followed once, kept 5 minutes), or the URL itself.
    fn redirected(&self, input: &str, agent: Option<&str>) -> String {
        if let Some((at, to)) = self.redirects.lock().unwrap().get(input) { if at.elapsed() < Duration::from_secs(300) { return to.clone(); } }
        let mut b = ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_secs(5)).timeout(Duration::from_secs(8));
        if let Some(a) = agent { b = b.user_agent(a); }
        let to = match b.build().get(input).set("Range", "bytes=0-0").call() {
            Ok(r) if (300..400).contains(&r.status()) => r.header("Location").filter(|l| l.starts_with("http")).map(str::to_string),
            _ => None,
        };
        let Some(to) = to else { return input.to_string() };
        self.redirects.lock().unwrap().insert(input.to_string(), (Instant::now(), to.clone()));
        to
    }

    /// Sends a player straight to a media key's file (a redirect to where the provider keeps it, or this PC's
    /// /media URL), so a player that reads MKV and seeks by byte range (Media Foundation, mpv) plays it as it is.
    pub fn direct(&self, core: &Core, request: tiny_http::Request, key: &str) {
        crate::skips::note_playback();
        if let Some(id) = key.strip_prefix("own:") {
            if core.link.in_app() && core.media.as_ref().and_then(|media| media.file(id)).is_none() && self.remote_media.contains(core, id) {
                self.remote_media.serve(core, request, id);
                return;
            }
        }
        let host = request.headers().iter().find(|h| h.field.equiv("Host")).map(|h| h.value.as_str().to_string()).unwrap_or_else(|| "127.0.0.1".into());
        // Do not probe a live channel first. A second connection can exhaust the playlist's limit.
        let to = if key.starts_with("live|") { live::direct(core, key) }
        else if key.starts_with("past|") { live::past(core, key).map(|p| p.0) }
        else if key.starts_with("tor:") { self.torrent_url(core, key, &host) } else if let Some(id) = key.strip_prefix("own:") { core.media.as_ref().and_then(|m| m.file(id))
            .map(|p| format!("/media/{id}/file.{}", p.extension().and_then(|e| e.to_str()).unwrap_or("mkv"))) } else {
            self.index().and_then(|ix| self.source(core, &ix, key)).map(|(input, agent)| self.redirected(&input, agent.as_deref()))
        };
        let reply = match to {
            Some(to) => tiny_http::Response::from_string("").with_status_code(302)
                .with_header(tiny_http::Header::from_bytes(&b"Location"[..], to.as_bytes()).unwrap())
                .with_header(tiny_http::Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap()),
            None => tiny_http::Response::from_string("can't open that").with_status_code(404),
        };
        let _ = request.respond(reply);
    }

    /// Plays a media key as fragmented MP4 from `start` seconds: the video as it is, the sound as stereo AAC, so a
    /// browser or Media Foundation can play what the provider sends as MKV, TS, AC3 or DTS. ffmpeg runs for as long
    /// as the client reads; the answer goes from its own thread, so long plays don't hold the server's workers.
    pub fn stream(&self, core: &Core, request: tiny_http::Request, key: &str, start: f64) {
        crate::skips::note_playback();
        let source = self.index().and_then(|ix| self.source(core, &ix, key));
        let (Some((input, agent)), Some((ffmpeg, _))) = (source, crate::skips::tools()) else {
            let _ = request.respond(tiny_http::Response::from_string("can't open that").with_status_code(404));
            return;
        };
        let mut c = std::process::Command::new(ffmpeg);
        c.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        if input.starts_with("http") {
            c.args(["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"]);
            if let Some(a) = &agent { c.args(["-user_agent", a]); }
        }
        let input = if input.starts_with("http") { self.redirected(&input, agent.as_deref()) } else { input };
        if start > 0.5 { c.args(["-ss", &format!("{start:.3}")]); }
        c.args(["-i", &input]);
        // Media Foundation and Safari want HEVC tagged hvc1 in MP4 (ffmpeg's default is hev1).
        if self.probes.lock().unwrap().get(key).is_some_and(|p| p["video"] == "hevc") { c.args(["-tag:v", "hvc1"]); }
        c.args(["-map", "0:v:0", "-map", "0:a:0?", "-c:v", "copy", "-c:a", "aac", "-ac", "2", "-b:a", "192k", "-sn", "-dn",
            "-f", "mp4", "-movflags", "frag_keyframe+empty_moov+default_base_moof", "pipe:1"]);
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        no_window(&mut c);
        let Ok(mut child) = c.spawn() else {
            let _ = request.respond(tiny_http::Response::from_string("ffmpeg didn't start").with_status_code(500));
            return;
        };
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            let headers = vec![
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"video/mp4"[..]).unwrap(),
                tiny_http::Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap(),
                tiny_http::Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap(),
            ];
            let _ = request.respond(tiny_http::Response::new(tiny_http::StatusCode(200), headers, out, None, None));
            let _ = child.kill();
            let _ = child.wait();
        });
    }

    // ---- homes --------------------------------------------------------------------------------------------------

    fn rankings(&self, core: &Core, shows: bool) -> Arc<Vec<(&'static str, Vec<i64>)>> {
        let kind = if shows { "shows" } else { "movies" };
        if let Some((at, r)) = self.rankings.lock().unwrap().get(kind) { if at.elapsed() < Duration::from_secs(6 * 3600) && !r.is_empty() { return r.clone(); } }
        let lists: [(&'static str, &str); 3] = if shows { [("trending", "trending/tv/week"), ("new", "tv/on_the_air"), ("popular", "tv/popular")] }
            else { [("trending", "trending/movie/week"), ("new", "movie/now_playing"), ("popular", "movie/popular")] };
        let key = core.tmdb_key();
        let got: Vec<(&'static str, Vec<i64>)> = lists.iter().map(|(name, path)| {
            let mut ids = Vec::new();
            for page in 1..=3 {
                let Some(body) = core.meta.tmdb(path, &format!("page={page}"), &key) else { break };
                let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                for r in v["results"].as_array().into_iter().flatten() { if let Some(id) = r["id"].as_i64() { if !ids.contains(&id) { ids.push(id); } } }
            }
            (*name, ids)
        }).collect();
        let r = Arc::new(got);
        if r.iter().any(|(_, l)| !l.is_empty()) { self.rankings.lock().unwrap().insert(kind, (Instant::now(), r.clone())); }
        r
    }

    fn home(&self, core: &Core, ix: &Index, shows: bool, logos: bool) -> Value {
        let lists = self.rankings(core, shows);
        let owned: Vec<Owned> = owned(core).into_iter().filter(|o| o.show == shows).collect();
        let owned_keys: HashSet<&str> = owned.iter().map(|o| o.own_key.as_str()).collect();
        let card = |id: i64| -> Option<Value> {
            let (info, q) = if shows { (ix.tv.get(&id)?, ix.shows.get(&id)?.iter().map(|c| c.quality).max().unwrap_or(0)) }
                else { (ix.movies.get(&id)?, ix.films.get(&id)?.iter().map(|c| c.quality).max().unwrap_or(0)) };
            let mut c = info_card(info, shows, q);
            c["owned"] = json!(owned_keys.contains(own_key(&info.title, info.year).as_str()));
            Some(c)
        };
        let mut used = HashSet::new();
        let mut pick = |list: &str, count: usize, need_backdrop: bool| -> Vec<Value> {
            let ids = lists.iter().find(|(n, _)| *n == list).map(|(_, l)| l.as_slice()).unwrap_or_default();
            let mut seen = HashSet::new();
            let available = ids.iter().filter_map(|id| card(*id)).filter(|c| seen.insert(c["key"].as_str().unwrap_or("").to_string()));
            let mut out = Vec::with_capacity(count);
            // Count available titles before skipping hero picks, preserving their original ranks.
            for (i, mut c) in available.enumerate() {
                if list == "trending" { c["rank"] = json!(i + 1); }
                let key = c["key"].as_str().unwrap_or("").to_string();
                if used.contains(&key) || (need_backdrop && c["backdrop"].is_null()) { continue; }
                used.insert(key);
                out.push(c);
                if out.len() == count { break; }
            }
            out
        };
        let mut featured = pick("trending", 6, true);
        let mut shelves = vec![
            json!({ "id": "trending", "title": "Trending this week", "style": "posters", "items": pick("trending", 14, false) }),
            json!({ "id": "new", "title": if shows { "Airing now" } else { "New releases" }, "style": "wide", "items": pick("new", 8, true) }),
            json!({ "id": "popular", "title": "Popular", "style": "posters", "items": pick("popular", 14, false) }),
        ];
        shelves.retain(|s| s["items"].as_array().is_some_and(|a| !a.is_empty()));
        if !owned.is_empty() {
            let recent: Vec<Value> = owned.iter().take(20).map(|o| o.card.clone()).collect();
            shelves.insert(shelves.len().min(1), json!({ "id": "server-recent", "title": "Recently added to your server", "style": "posters", "items": recent }));
        }
        // The hero's logo art, from TMDB's details (cached here, so the title page then opens at once).
        if logos {
            for c in &mut featured {
                if let Some(d) = details(core, shows, c["tmdb"].as_i64().unwrap_or(0)) { c["logo"] = d["logo"].clone(); }
            }
        }
        let order = if shows { &ix.show_order } else { &ix.movie_order };
        let all: Vec<Value> = order.iter().take(400).filter_map(|id| card(*id)).collect();
        // Move the finished cards into the response without serializing each Value again.
        let mut home = json!({ "allTitle": if shows { "All shows" } else { "All movies" } });
        home["featured"] = Value::Array(featured);
        home["shelves"] = Value::Array(shelves);
        home["all"] = Value::Array(all);
        home["owned"] = Value::Array(owned.into_iter().map(|o| o.card).collect());
        home
    }

    /// The complete merged catalogue for one kind: every provider title (canonical by TMDB id, one card
    /// with both availability flags) plus server titles with no provider match. `playlist` (a login uid)
    /// restricts provider copies to that playlist. Unlike home()'s first-400 grid this is everything.
    fn browse(&self, core: &Core, ix: &Index, query: &HashMap<String, String>) -> Value {
        let shows = matches!(query.get("kind").map(String::as_str), Some("shows") | Some("show"));
        let owned_list = owned(core);
        let merged = merged_catalogue(ix, shows, &owned_list, query.get("playlist").map(String::as_str));
        let limit = query.get("limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(200).clamp(1, 100_000);
        let offset = query.get("offset").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
        browse_page(merged,
            query.get("scope").map(String::as_str).unwrap_or("all"),
            query.get("q").map(String::as_str).unwrap_or(""),
            query.get("genre").map(String::as_str).unwrap_or(""),
            query.get("sort").map(String::as_str).unwrap_or("title"),
            offset, limit)
    }

    // ---- a title ------------------------------------------------------------------------------------------------

    fn recent_show<'a>(ix: &'a Index, id: i64, positions: &serde_json::Map<String, Value>) -> Option<&'a ShowCopy> {
        ix.shows.get(&id).and_then(|copies| copies.iter().max_by_key(|c| {
                let prefix = format!("ep|{}|{}/", ix.logins[c.login].uid, c.series);
                let at = positions.iter().filter(|(k, p)| k.starts_with(&prefix) && meaningful(p))
                    .filter_map(|(_, p)| p["t"].as_i64()).max().unwrap_or(0);
                (at, c.quality, c.added)
            }))
    }

    fn preferred_show(ix: &Index, id: i64, policy: SourcePolicy) -> Option<&ShowCopy> {
        ix.shows.get(&id)?.iter().min_by_key(|c| {
            let name = ix.by_series.get(&(c.login, c.series.clone())).map(|(_, n, _)| n.as_str()).unwrap_or("");
            (policy.rank(name, c.quality as i64, None), -c.added)
        })
    }

    fn title(&self, core: &Core, ix: &Index, show: bool, id: i64, policy: SourcePolicy) -> Value {
        let d = details(core, show, id);
        let info = if show { ix.tv.get(&id).cloned() } else { ix.movies.get(&id).cloned() };
        let mut card = match &info {
            Some(i) => info_card(i, show, 0),
            None => d.as_ref().map(|d| json!({ "key": format!("{}:{id}", if show { "show" } else { "movie" }), "title": d["title"], "poster": d["poster"],
                "backdrop": d["backdrop"], "year": d["year"], "rating": d["tmdbScore"], "overview": d["overview"], "tmdb": id, "show": show,
                "genres": d["genres"] })).unwrap_or(json!({ "key": format!("{}:{id}", if show { "show" } else { "movie" }), "tmdb": id, "show": show })),
        };
        let positions = self.positions(core);
        let mine: Vec<Owned> = owned(core).into_iter().filter(|o| o.show == show && o.tmdb == Some(id)).collect();
        let own_files: Vec<Value> = mine.iter().flat_map(|o| o.files.iter().cloned()).map(|mut f| {
            let key = f["mediaKey"].as_str().unwrap_or("").to_string();
            if let Some(p) = positions.get(&key) { f["position"] = p.clone(); }
            f
        }).collect();
        let own_files: Vec<Value> = own_files.into_iter().map(|mut f| {
            if let Some(probe) = self.probes.lock().unwrap().get(f["mediaKey"].as_str().unwrap_or("")) { f["probe"] = probe.clone(); }
            f
        }).collect();
        if let Some(o) = mine.first() { if card["poster"].is_null() { card = o.card.clone(); } }
        let mut out = json!({ "card": card, "details": d, "own": own_files });
        if !show {
            let copies: Vec<Value> = ix.films.get(&id).map(|cs| {
                let mut cs: Vec<&FilmCopy> = cs.iter().collect();
                let probes = self.probes.lock().unwrap();
                cs.sort_by_key(|c| {
                    let key = format!("movie|{}|{}", ix.logins[c.login].uid, c.stream);
                    (policy.rank(&c.name, c.quality as i64, probes.get(&key)), -c.added)
                });
                cs.into_iter().map(|c| {
                    let l = &ix.logins[c.login];
                    let key = format!("movie|{}|{}", l.uid, c.stream);
                    json!({ "label": quality_label(c.quality).unwrap_or("Copy"), "url": format!("{}/movie/{}/{}/{}.{}", l.url, l.user, l.pass, c.stream, c.ext),
                        "mediaKey": key, "quality": c.quality, "position": positions.get(&key),
                        "name": c.name, "provider": l.name, "ext": c.ext, "added": c.added,
                        "version": version_label(&c.name, quality_label(c.quality)).0, "probe": probes.get(&key) })
                }).collect()
            }).unwrap_or_default();
            if let Some(f) = own_files.iter().chain(copies.iter()).filter(|f| meaningful(&f["position"]))
                .max_by_key(|f| f["position"]["t"].as_i64().unwrap_or(0)).filter(|f| !finished(&f["position"])) {
                let play = json!({"url": f["url"], "title": out["card"]["title"], "mediaKey": f["mediaKey"],
                    "intro": f["intro"], "credits": f["credits"]});
                let mut row = json!({"key": f["mediaKey"], "card": out["card"], "name": out["card"]["title"], "play": play});
                set_progress(&mut row, &f["position"]);
                out["continuation"] = row;
            }
            if out["continuation"].is_null() {
                let pref = pref_value(core, false, id, None);
                let best = own_files.iter().chain(copies.iter())
                    .min_by_key(|f| (!pref.as_deref().is_some_and(|p| pref_matches(p, f["mediaKey"].as_str().unwrap_or(""))), policy.rank_row(f)));
                if let Some(f) = best {
                    out["recommended"] = json!({"key": f["mediaKey"], "play": {"url": f["url"], "title": out["card"]["title"],
                        "mediaKey": f["mediaKey"], "intro": f["intro"], "credits": f["credits"]}});
                }
            }
            out["copies"] = json!(copies);
        } else {
            let recent = Self::recent_show(ix, id, &positions);
            let pref = pref_value(core, true, id, None);
            let preferred = pref.as_deref().and_then(pref_series)
                .and_then(|(uid, series)| ix.shows.get(&id)?.iter().find(|c| ix.logins[c.login].uid == uid && c.series == series))
                .or_else(|| Self::preferred_show(ix, id, policy));
            let mut episodes = preferred.map(|c| self.provider_episodes(core, ix, c.login, &c.series, &positions)).unwrap_or_default();
            if let Some(c) = recent.filter(|c| preferred.is_none_or(|p| p.login != c.login || p.series != c.series)) {
                // Keep the exact version for a resume, but offer suitable versions of unwatched episodes.
                let prefix = format!("ep|{}|{}/", ix.logins[c.login].uid, c.series);
                if positions.iter().any(|(k, p)| k.starts_with(&prefix) && meaningful(p)) {
                    episodes.extend(self.provider_episodes(core, ix, c.login, &c.series, &positions));
                }
            }
            if let Some(copies) = ix.shows.get(&id) {
                for c in copies.iter().filter(|c| preferred.is_none_or(|p| p.login != c.login || p.series != c.series)
                    && recent.is_none_or(|p| p.login != c.login || p.series != c.series)) {
                    episodes.extend(self.provider_episodes_cached(core, ix, c.login, &c.series, &positions));
                }
            }
            let probes = self.probes.lock().unwrap();
            for e in &mut episodes {
                if let Some(probe) = probes.get(e["mediaKey"].as_str().unwrap_or("")) { e["probe"] = probe.clone(); }
            }
            drop(probes);
            let merged = source_policy::ordered_episodes(own_files.into_iter().chain(episodes.iter().cloned()).collect(), policy);
            out["continuation"] = continuation(&out["card"], &merged).unwrap_or(Value::Null);
            if out["continuation"].is_null() && !merged.is_empty() {
                out["recommended"] = episode_choice(&out["card"], &merged, 0, false);
            }
            out["episodes"] = json!(episodes);
        }
        out
    }

    fn series_info(&self, core: &Core, ix: &Index, login: usize, series: &str, fresh: bool) -> Option<Arc<Value>> {
        let _ = core;
        let l = ix.logins.get(login)?;
        let key = format!("{}|{series}", l.uid);
        if let Some((at, v)) = self.series.lock().unwrap().get(&key) { if !fresh || at.elapsed() < Duration::from_secs(6 * 3600) { return Some(v.clone()); } }
        let file = self.dir.join("series").join(format!("{}-{}.json", &crate::provider::source_key("XTREAM", &l.url, &l.user)[..16], series.replace(['/', '\\'], "")));
        self.series_loads.get(file.clone(), || {
            if let Some((at, v)) = self.series.lock().unwrap().get(&key) {
                if !fresh || at.elapsed() < Duration::from_secs(6 * 3600) { return Some(v.clone()); }
            }
            let disk: Option<Value> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok());
            let age = std::fs::metadata(&file).ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).unwrap_or(Duration::MAX);
            let v = if disk.is_some() && (!fresh || age < Duration::from_secs(6 * 3600)) { disk } else {
                let url = format!("{}/player_api.php?username={}&password={}&action=get_series_info&series_id={series}", l.url,
                    crate::search::enc(&l.user), crate::search::enc(&l.pass));
                let mut req = ureq::get(&url).timeout(Duration::from_secs(20));
                if !l.agent.is_empty() { req = req.set("User-Agent", &l.agent); }
                match req.call().ok().and_then(|r| r.into_json::<Value>().ok()) {
                    Some(v) if v.get("episodes").is_some() => {
                        let _ = std::fs::create_dir_all(file.parent().unwrap());
                        let _ = std::fs::write(&file, v.to_string());
                        Some(v)
                    }
                    _ => disk,
                }
            }?;
            let v = Arc::new(v);
            self.series.lock().unwrap().insert(key, (Instant::now(), v.clone()));
            Some(v)
        })
    }

    /// A provider show's episodes in order, each playable, with its saved position.
    fn provider_episodes(&self, core: &Core, ix: &Index, login: usize, series: &str, positions: &serde_json::Map<String, Value>) -> Vec<Value> {
        let Some(info) = self.series_info(core, ix, login, series, true) else { return vec![] };
        Self::episodes_from_info(ix, login, series, positions, &info)
    }

    fn episodes_from_info(ix: &Index, login: usize, series: &str, positions: &serde_json::Map<String, Value>, info: &Value) -> Vec<Value> {
        let l = &ix.logins[login];
        let source_name = ix.by_series.get(&(login, series.to_string())).map(|(_, n, _)| n.as_str()).unwrap_or("");
        let mut out = Vec::new();
        let seasons: Vec<(i64, &Value)> = match &info["episodes"] {
            Value::Object(m) => m.iter().map(|(k, v)| (k.parse().unwrap_or(0), v)).collect(),
            Value::Array(a) => a.iter().enumerate().map(|(i, v)| (i as i64 + 1, v)).collect(),
            _ => vec![],
        };
        for (season, list) in seasons {
            for e in list.as_array().into_iter().flatten() {
                let id = text(&e["id"]);
                if id.is_empty() { continue; }
                let n = num(&e["episode_num"]);
                let s = if num(&e["season"]) > 0 { num(&e["season"]) } else { season };
                let ext = Some(text(&e["container_extension"])).filter(|x| !x.is_empty()).unwrap_or_else(|| "mkv".into());
                let key = format!("ep|{}|{series}/{id}", l.uid);
                let name = episode_name(&text(&e["title"]));
                let info = &e["info"];
                let video = &info["video"];
                let audio = &info["audio"];
                let width = num(&video["width"]);
                let height = num(&video["height"]);
                // Xtream series info often includes stream metadata from the provider's own probe.
                // Preserve its provenance; a successful local probe takes priority.
                let advertised = (width > 0 && height > 0).then(|| json!({
                    "width": width, "height": height, "video": video["codec_name"],
                    "audio": audio["codec_name"], "channels": audio["channels"],
                    "languages": audio["tags"]["language"].as_str().map(|l| vec![l]).unwrap_or_default(),
                    "hdr": match video["color_transfer"].as_str() { Some("smpte2084") => Some("HDR10"), Some("arib-std-b67") => Some("HLG"), _ => None },
                    "duration": num(&info["duration_secs"]), "bitrate": num(&info["bitrate"]) * 1000,
                    "metadataOrigin": "provider"
                }));
                let added = num(&e["added"]);
                out.push(json!({ "season": s, "episode": n, "name": name, "overview": e["info"]["plot"].as_str().filter(|p| !p.is_empty()),
                    "still": e["info"]["movie_image"].as_str().filter(|p| p.starts_with("http")), "mediaKey": key,
                    "url": format!("{}/series/{}/{}/{id}.{ext}", l.url, l.user, l.pass), "position": positions.get(&key),
                    "quality": quality(source_name), "sourceName": source_name, "probe": advertised,
                    "added": if added > 0 && added < 1_000_000_000_000 { added * 1000 } else { added },
                    "label": format!("S{s} E{n}") }));
            }
        }
        out.sort_by_key(|e| (e["season"].as_i64().unwrap_or(0), e["episode"].as_i64().unwrap_or(0)));
        out
    }

    // ---- positions and Keep watching ---------------------------------------------------------------------------

    /// Every saved position for the main profile: own files ("own:<id>") and the account's ("movie|…", "ep|…").
    fn positions(&self, core: &Core) -> serde_json::Map<String, Value> {
        let mut out = self.own.lock().unwrap().clone();
        core.link.synced(|s| for (k, v) in &s.positions {
            if let Some(rest) = k.strip_prefix("main|") { out.insert(rest.to_string(), v.clone()); }
        });
        out
    }

    fn save_position(&self, core: &Core, ix: &Index, v: &Value) -> Result<(), String> {
        let key = v["key"].as_str().ok_or("no key")?;
        let (p, d) = (v["p"].as_i64().ok_or("no p")?, v["d"].as_i64().unwrap_or(0));
        let record = json!({ "p": p, "d": d, "t": now_ms() });
        if key.starts_with("own:") {
            let mut own = self.own.lock().unwrap();
            own.insert(key.to_string(), record);
            let file = self.dir.join("positions.json");
            let temp = file.with_extension("tmp");
            std::fs::write(&temp, Value::Object(own.clone()).to_string()).map_err(|e| e.to_string())?;
            std::fs::rename(temp, file).map_err(|e| e.to_string())?;
            return Ok(());
        }
        let mut parts = key.splitn(3, '|');
        let (kind, uid) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        if !matches!(kind, "movie" | "ep") || !ix.logins.iter().any(|l| l.uid == uid) { return Err("unknown key".into()); }
        let full = format!("main|{key}");
        core.link.remember_position(&full, record.clone());
        // A client saves every few seconds while playing. Every account write reaches every signed-in device, so
        // the account gets one at most once a minute, and at once when playback pauses or stops ("final").
        let urgent = v["final"].as_bool().unwrap_or(false);
        // Written to the account off the request: a slow account server mustn't hold the player.
        let link = core.link.clone();
        let lan = core.lan.clone();
        std::thread::spawn(move || { if let Err(e) = link.sync_position(&full, record, urgent, |r| lan.share(r)) { eprintln!("api: position not synced: {e}"); } });
        Ok(())
    }

    fn watchlist(&self, core: &Core, ix: &Index, activity: &[Value]) -> Vec<Value> {
        let mine = owned(core);
        let mut cards = Vec::new();
        let mut seen = HashSet::new();
        core.link.synced(|synced| {
            for ((collection, key), _) in &synced.shared {
                if collection != "fv" { continue; }
                let mut parts = key.splitn(3, '|');
                let (Some(kind), Some(uid), Some(id)) = (parts.next(), parts.next(), parts.next()) else { continue };
                if !matches!(kind, "movie" | "show") { continue; }
                let show = kind == "show";
                let tmdb = if uid == "tmdb" { id.parse().ok() } else {
                    ix.logins.iter().position(|l| l.uid == uid).and_then(|login| {
                        if show { ix.by_series.get(&(login, id.to_string())).and_then(|v| v.0) }
                        else { ix.by_stream.get(&(login, id.to_string())).copied() }
                    })
                };
                let Some(id) = tmdb else { continue };
                if !seen.insert((show, id)) { continue; }
                let info = if show { ix.tv.get(&id) } else { ix.movies.get(&id) };
                if let Some(info) = info {
                    // Best copy quality and the owned mark, as the home shelves carry them: the
                    // watchlist poster's badges draw from the same fields everywhere else.
                    let q = if show { ix.shows.get(&id).map(|v| v.iter().map(|c| c.quality).max().unwrap_or(0)).unwrap_or(0) }
                        else { ix.films.get(&id).map(|v| v.iter().map(|c| c.quality).max().unwrap_or(0)).unwrap_or(0) };
                    let mut c = info_card(info, show, q);
                    c["owned"] = json!(mine.iter().any(|o| o.show == show && o.tmdb == Some(id)));
                    cards.push(c);
                }
                else if let Some(o) = mine.iter().find(|o| o.show == show && o.tmdb == Some(id)) { cards.push(o.card.clone()); }
            }
        });
        let by_title: HashMap<_, _> = activity.iter().filter_map(|row| Some((row["identity"].as_str()?, row))).collect();
        for card in &mut cards {
            if let Some(row) = by_title.get(title_identity(card).as_str()) {
                card["activity"] = json!({
                    "updated_at": row["updated_at"], "detail": row["detail"], "episode_name": row["episode_name"],
                    "progress": row["progress"].as_f64().unwrap_or(0.0), "left": row["left"], "up_next": row["up_next"].as_bool().unwrap_or(false),
                    "completed": row["completed"].as_bool().unwrap_or(false), "state": row["state"],
                    "new_episode": row["new_episode"].as_bool().unwrap_or(false), "art": row["art"]
                });
            }
        }
        cards.sort_by_key(|c| (-c["activity"]["updated_at"].as_i64().unwrap_or(0), c["title"].as_str().unwrap_or("").to_lowercase()));
        cards
    }

    fn set_watchlist(&self, core: &Core, ix: &Index, value: &Value) -> Result<(), String> {
        let id = value["tmdb"].as_i64().filter(|id| *id > 0).ok_or("missing title id")?;
        let show = value["show"].as_bool().ok_or("missing title type")?;
        let saved = value["saved"].as_bool().ok_or("missing saved state")?;
        let kind = if show { "show" } else { "movie" };
        let canonical = format!("{kind}|tmdb|{id}");
        let mut keys = vec![canonical];
        if show {
            if let Some(copies) = ix.shows.get(&id) {
                keys.extend(copies.iter().map(|c| format!("{kind}|{}|{}", ix.logins[c.login].uid, c.series)));
            }
        } else if let Some(copies) = ix.films.get(&id) {
            keys.extend(copies.iter().map(|c| format!("{kind}|{}|{}", ix.logins[c.login].uid, c.stream)));
        }
        if saved {
            // Use the existing provider favourite when available, including for Compose clients.
            let key = keys.get(1).unwrap_or(&keys[0]);
            core.link.put_and_share("fv", key, json!(true), |r| core.lan.share(r))?;
        } else {
            for key in keys {
                if core.link.shared("fv", &key).is_some() {
                    core.link.remove_and_share("fv", &key, |r| core.lan.share(r))?;
                }
            }
        }
        Ok(())
    }

    /// Set (or clear) the source the user chose for a title/episode in the selector: stored in the
    /// synced "srcpref" collection (per-episode key plus the series-wide one for shows), so Play,
    /// resume-by-recommendation and the selector's Recommended badge all follow the same copy.
    fn set_source_pref(&self, core: &Core, value: &Value) -> Result<(), String> {
        let key = value["key"].as_str().filter(|k| !k.is_empty()).ok_or("missing source key")?;
        let id = value["tmdb"].as_i64().filter(|id| *id > 0).ok_or("missing title id")?;
        let show = value["show"].as_bool().ok_or("missing title type")?;
        let saved = value["saved"].as_bool().unwrap_or(true);
        let at = value["season"].as_i64().zip(value["episode"].as_i64());
        let keys = pref_keys(show, id, at);
        if saved {
            for k in &keys {
                core.link.put_and_share("srcpref", k, json!(key), |r| core.lan.share(r))?;
            }
        } else {
            for k in &keys {
                if core.link.shared("srcpref", k).is_some() {
                    core.link.remove_and_share("srcpref", k, |r| core.lan.share(r))?;
                }
            }
        }
        Ok(())
    }

    fn watching(&self, core: &Core, ix: &Index) -> Vec<Value> {
        self.visible_watching(core, &self.activity(core, ix, SourcePolicy::default()))
    }

    fn visible_watching(&self, core: &Core, activity: &[Value]) -> Vec<Value> {
        core.link.synced(|synced| activity.iter().filter(|row| {
            if row["completed"] == true { return false; }
            let key = format!("main|{}", row["identity"].as_str().unwrap_or(""));
            let cutoff = synced.shared.get(&("cw".into(), key)).and_then(|v| v["t"].as_i64());
            cutoff.is_none_or(|t| row["updated_at"].as_i64().unwrap_or(0) > t)
        }).take(24).cloned().collect())
    }

    fn dismiss_watching(&self, core: &Core, ix: &Index, value: &Value) -> Result<(), String> {
        let identity = value["identity"].as_str().ok_or("missing title identity")?;
        let at = value["updated_at"].as_i64().filter(|t| *t > 0).ok_or("missing activity timestamp")?;
        let activity = self.activity(core, ix, SourcePolicy::default());
        let latest = activity.iter().find(|row| row["identity"] == identity).ok_or("title has no activity")?;
        let at = at.min(latest["updated_at"].as_i64().unwrap_or(at));
        let key = format!("main|{identity}");
        let previous = core.link.shared("cw", &key).and_then(|v| v["t"].as_i64()).unwrap_or(0);
        core.link.put_and_share("cw", &key, json!({"t": at.max(previous)}), |r| core.lan.share(r))
    }

    fn activity(&self, core: &Core, ix: &Index, policy: SourcePolicy) -> Vec<Value> {
        let positions = self.positions(core);
        let mut rows: Vec<_> = positions.iter().filter(|(_, v)| meaningful(v)).collect();
        rows.sort_by_key(|(_, v)| -v["t"].as_i64().unwrap_or(0));
        let mine = owned(core);
        let mut out = Vec::new();
        let mut seen_titles = HashSet::new();
        for (key, pos) in rows {
            let candidate = if let Some(id) = key.strip_prefix("own:") {
                mine.iter().find_map(|o| {
                    let i = o.files.iter().position(|f| f["id"].as_str() == Some(id))?;
                    let item = json!({"card": o.card, "key": key, "name": o.card["title"], "art": o.card["backdrop"]});
                    let files = o.files.iter().cloned().map(|mut f| {
                        f["position"] = positions.get(f["mediaKey"].as_str().unwrap_or("")).cloned().unwrap_or(Value::Null);
                        f
                    }).collect::<Vec<_>>();
                    let play = own_playing(o, &files[i]);
                    Some((item, if o.show { files } else { vec![] }, play))
                })
            } else { self.provider_watching(core, ix, key, &positions) };
            let Some((mut item, mut episodes, play)) = candidate else { continue };
            let card = &item["card"];
            let show = card["show"] == true;
            let identity = title_identity(card);
            if !seen_titles.insert(identity.clone()) { continue; }
            if show {
                if let Some(id) = card["tmdb"].as_i64() {
                    for o in mine.iter().filter(|o| o.show && o.tmdb == Some(id)) {
                        for mut f in o.files.iter().cloned() {
                            f["position"] = positions.get(f["mediaKey"].as_str().unwrap_or("")).cloned().unwrap_or(Value::Null);
                            episodes.push(f);
                        }
                    }
                    if let Some(c) = Self::preferred_show(ix, id, policy) {
                        episodes.extend(self.provider_episodes_cached(core, ix, c.login, &c.series, &positions));
                    }
                }
                let probes = self.probes.lock().unwrap();
                for e in &mut episodes {
                    if let Some(probe) = probes.get(e["mediaKey"].as_str().unwrap_or("")) { e["probe"] = probe.clone(); }
                }
                drop(probes);
                let episodes = source_policy::ordered_episodes(episodes, policy);
                if let Some(row) = continuation(card, &episodes) { item = row; }
                else if let Some(last) = episodes.iter().filter(|e| meaningful(&e["position"])).max_by_key(|e| e["position"]["t"].as_i64().unwrap_or(0)) {
                    item["detail"] = last["label"].clone();
                    item["episode_name"] = last["name"].clone();
                    if let Some(still) = last["still"].as_str().filter(|x| !x.is_empty()) { item["art"] = json!(still); }
                    item["completed"] = json!(finished(&last["position"]));
                    if item["completed"] == true { item["progress"] = json!(1.0); }
                } else if !finished(pos) {
                    set_progress(&mut item, pos);
                }
            } else {
                item["completed"] = json!(finished(pos));
                if !finished(pos) {
                    item["play"] = play;
                    set_progress(&mut item, pos);
                } else { item["progress"] = json!(1.0); }
            }
            item["identity"] = json!(identity);
            item["updated_at"] = pos["t"].clone();
            item["state"] = json!(if item["completed"] == true {
                if show { "caught_up" } else { "watched" }
            } else if item["new_episode"] == true { "new_episode" }
            else if item["up_next"] == true { "up_next" } else { "in_progress" });
            out.push(item);
        }
        out
    }

    fn provider_watching(&self, core: &Core, ix: &Index, key: &str, positions: &serde_json::Map<String, Value>) -> Option<(Value, Vec<Value>, Value)> {
        let mut parts = key.splitn(3, '|');
        let (kind, uid, id) = (parts.next()?, parts.next()?, parts.next()?);
        let login = ix.logins.iter().position(|l| l.uid == uid)?;
        let l = &ix.logins[login];
        if kind == "movie" {
            let tmdb = *ix.by_stream.get(&(login, id.to_string()))?;
            let info = ix.movies.get(&tmdb)?;
            let copy = ix.films.get(&tmdb)?.iter().find(|c| c.login == login && c.stream == id)?;
            let card = info_card(info, false, copy.quality);
            let play = json!({ "url": format!("{}/movie/{}/{}/{id}.{}", l.url, l.user, l.pass, copy.ext), "title": info.title, "mediaKey": key, "next": [] });
            return Some((json!({ "key": key, "card": card, "name": info.title, "detail": null, "art": info.backdrop }), vec![], play));
        }
        let (series, _episode) = id.split_once('/')?;
        let (tmdb, name, cover) = ix.by_series.get(&(login, series.to_string()))?.clone();
        let info = tmdb.and_then(|t| ix.tv.get(&t)).cloned();
        let title = info.as_ref().map(|i| i.title.clone()).unwrap_or_else(|| clean_title(&name));
        let card = info.as_ref().map(|i| info_card(i, true, 0)).unwrap_or_else(|| json!({ "key": format!("series:{uid}:{series}"), "title": title,
            "poster": cover, "show": true }));
        let episodes = self.provider_episodes_cached(core, ix, login, series, positions);
        Some((json!({ "key": key, "card": card, "name": title, "art": info.and_then(|i| i.backdrop) }), episodes, Value::Null))
    }

    /// As [provider_episodes], but from the copy already kept when there is one (Keep watching mustn't ask the
    /// provider about twenty shows each time it's drawn).
    fn provider_episodes_cached(&self, core: &Core, ix: &Index, login: usize, series: &str, positions: &serde_json::Map<String, Value>) -> Vec<Value> {
        let _ = core;
        let l = &ix.logins[login];
        let key = format!("{}|{series}", l.uid);
        let cached = self.series.lock().unwrap().get(&key).map(|(_, v)| v.clone());
        let info = cached.or_else(|| {
            let file = self.dir.join("series").join(format!("{}-{}.json", &crate::provider::source_key("XTREAM", &l.url, &l.user)[..16], series.replace(['/', '\\'], "")));
            std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).map(Arc::new)
        });
        info.map(|v| Self::episodes_from_info(ix, login, series, positions, &v)).unwrap_or_default()
    }
}

fn title_identity(card: &Value) -> String {
    let kind = if card["show"] == true { "show" } else { "movie" };
    card["tmdb"].as_i64().map(|id| format!("{kind}|tmdb|{id}"))
        .unwrap_or_else(|| card["key"].as_str().unwrap_or("").to_string())
}

// Positions and durations are milliseconds, matching Compose's PlaybackPosition.
/// Synced-store keys for a title's set source: the per-episode key (shows) and the series-wide
/// one that applies to every episode of the show; films have just their own key.
fn pref_keys(show: bool, id: i64, at: Option<(i64, i64)>) -> Vec<String> {
    if show {
        let mut v = vec![format!("show|{id}")];
        if let Some((s, e)) = at { v.push(format!("show|{id}|{s}|{e}")); }
        v
    } else {
        vec![format!("movie|{id}")]
    }
}

/// The user's set source media key for a title/episode, episode-specific beating series-wide.
fn pref_value(core: &Core, show: bool, id: i64, at: Option<(i64, i64)>) -> Option<String> {
    for k in pref_keys(show, id, at).iter().rev() {
        if let Some(s) = core.link.shared("srcpref", k).and_then(|v| v.as_str().map(str::to_owned)) {
            return Some(s);
        }
    }
    None
}

/// Does this row's media key belong to the set source? Exact for films and server files; a show
/// preference names one episode of a series copy, so every episode of that copy matches.
fn pref_matches(pref: &str, key: &str) -> bool {
    pref == key || pref.split_once('/').is_some_and(|(head, _)| key.starts_with(&format!("{head}/")))
}

/// A show preference's series copy, as (playlist uid, series id).
fn pref_series(pref: &str) -> Option<(String, String)> {
    let rest = pref.strip_prefix("ep|")?;
    let (uid, series) = rest.split_once('|')?;
    Some((uid.to_string(), series.split('/').next()?.to_string()))
}

fn finished(p: &Value) -> bool {
    let d = p["d"].as_i64().unwrap_or(0);
    d > 0 && p["p"].as_i64().unwrap_or(0) as f64 / d as f64 > 0.95
}

fn meaningful(p: &Value) -> bool {
    let d = p["d"].as_i64().unwrap_or(0);
    let minimum = if d > 0 { (d / 10).clamp(30_000, 120_000) } else { 120_000 };
    finished(p) || p["p"].as_i64().unwrap_or(0) >= minimum
}

fn merge_episodes(episodes: Vec<Value>) -> Vec<Value> {
    let mut merged = std::collections::BTreeMap::<_, Value>::new();
    for e in episodes {
        let season = e["season"].as_i64().unwrap_or(0);
        let key = (season == 0, season, e["episode"].as_i64().unwrap_or(0));
        let at = |e: &Value| if meaningful(&e["position"]) { e["position"]["t"].as_i64().unwrap_or(0) } else { 0 };
        let old = merged.entry(key).or_insert_with(|| e.clone());
        if at(&e) > at(old) { *old = e; }
    }
    merged.into_values().collect()
}

fn set_progress(row: &mut Value, pos: &Value) {
    let (p, d) = (pos["p"].as_i64().unwrap_or(0), pos["d"].as_i64().unwrap_or(0));
    row["progress"] = json!(if d > 0 { (p as f64 / d as f64).clamp(0.0, 1.0) } else { 0.0 });
    row["left"] = json!((d > p).then(|| { let m = ((d - p) / 60_000).max(1); if m >= 60 { format!("{}h {}m left", m / 60, m % 60) } else { format!("{m}m left") } }));
    if row["play"].is_object() { row["play"]["start"] = json!(p); }
}

fn continuation(card: &Value, episodes: &[Value]) -> Option<Value> {
    let (index, latest) = episodes.iter().enumerate().filter(|(_, e)| meaningful(&e["position"]))
        .max_by_key(|(_, e)| e["position"]["t"].as_i64().unwrap_or(0))?;
    let up_next = finished(&latest["position"]);
    let index = if up_next {
        (index + 1..episodes.len()).find(|&i| !finished(&episodes[i]["position"]))?
    } else { index };
    let mut row = episode_choice(card, episodes, index, up_next);
    row["new_episode"] = json!(up_next && episodes[index]["added"].as_i64().unwrap_or(0) > latest["position"]["t"].as_i64().unwrap_or(0)
        && card["status"] == "Running");
    Some(row)
}

fn episode_choice(card: &Value, episodes: &[Value], index: usize, up_next: bool) -> Value {
    let e = &episodes[index];
    let playing = |e: &Value| json!({"url": e["url"], "title": format!("{} · {}", e["label"].as_str().unwrap_or(""), e["name"].as_str().unwrap_or("")),
        "subtitle": card["title"], "mediaKey": e["mediaKey"], "intro": e["intro"], "credits": e["credits"],
        "tmdb": card["tmdb"], "show": true, "season": e["season"], "episode": e["episode"]});
    let mut play = playing(e);
    play["next"] = json!(episodes[index + 1..].iter().map(playing).collect::<Vec<_>>());
    let mut row = json!({"key": e["mediaKey"], "card": card, "name": card["title"], "detail": e["label"],
        "art": e["still"].as_str().or(card["backdrop"].as_str()), "episode_name": e["name"], "play": play, "up_next": up_next,
        "season": e["season"], "episode": e["episode"], "progress": 0.0});
    if meaningful(&e["position"]) && !finished(&e["position"]) { set_progress(&mut row, &e["position"]); }
    row
}

/// A provider version as people tell them apart, from the tag before its name's " - " (the Android app's
/// `versionLabel`): "4K-ES-HDR - …" → "Spanish · HDR · 4K", "4K-NF - …" → "Netflix · 4K". Untagged: the quality, else "".
fn version_label(name: &str, quality: Option<&str>) -> (String, i32) {
    const LANG: &[(&str, &str)] = &[("EN", "English"), ("ENG", "English"), ("GR", "Greek"), ("SE", "Swedish"), ("AL", "Albanian"), ("DE", "German"),
        ("IT", "Italian"), ("FR", "French"), ("ES", "Spanish"), ("PL", "Polish"), ("NL", "Dutch"), ("AR", "Arabic"), ("PT", "Portuguese"),
        ("TR", "Turkish"), ("IN", "Hindi"), ("IR", "Persian"), ("RU", "Russian"), ("DK", "Danish"), ("NO", "Norwegian"), ("FI", "Finnish"),
        ("SC", "Nordic"), ("KR", "Korean"), ("JP", "Japanese"), ("CN", "Chinese"), ("HU", "Hungarian"), ("RO", "Romanian"), ("CZ", "Czech"),
        ("EXYU", "Ex-Yu")];
    const WORDS: &[(&str, &str)] = &[("NF", "Netflix"), ("PCOK", "Peacock"), ("AMZN", "Prime Video"), ("AMZ", "Prime Video"), ("ATVP", "Apple TV+"),
        ("DSNP", "Disney+"), ("HMAX", "Max"), ("MAX", "Max"), ("PMTP", "Paramount+"), ("HULU", "Hulu"), ("STAN", "Stan"), ("SUBS", "subtitles"),
        ("DUB", "dubbed"), ("MULTI", "multi-language"), ("TOP", "Top picks")];
    const RES: &[&str] = &["4K", "8K", "FHD", "HD", "UHD", "QHD", "1080P", "720P", "1440P", "2160P", "4320P", "SD"];
    let tag = name.split_once(" - ").map(|(t, _)| t.trim()).filter(|t| !t.is_empty() && t.len() <= 12 && !t.chars().any(char::is_lowercase));
    let parts: Vec<&str> = tag.map(|t| t.split(['-', ' ']).filter(|p| !p.is_empty()).collect()).unwrap_or_default();
    let res = parts.iter().find(|p| RES.contains(p)).copied().or(quality);
    let find = |t: &[(&str, &'static str)], p: &str| t.iter().find(|(k, _)| *k == p).map(|(_, v)| *v);
    let mut words: Vec<&str> = parts.iter().filter(|p| !RES.contains(p)).map(|p| find(LANG, p).or(find(WORDS, p)).unwrap_or(p)).collect();
    words.extend(res);
    // English first, then untagged (usually English), then other languages.
    // English alone first, then English with another language, then untagged (usually English), then the rest.
    let langs: Vec<&&str> = parts.iter().filter(|p| find(LANG, p).is_some()).collect();
    let english = langs.iter().any(|p| **p == "EN" || **p == "ENG");
    let order = if english && langs.len() == 1 { 0 } else if english { 1 } else if langs.is_empty() { 2 } else { 3 };
    (words.join(" · "), order)
}

fn quality_label(q: i32) -> Option<&'static str> { match q { q if q >= 500 => Some("8K"), q if q >= 400 => Some("4K"), q if q >= 350 => Some("1440p"), q if q >= 300 => Some("1080p"), q if q >= 200 => Some("720p"), q if q >= 100 => Some("SD"), _ => None } }

/// "Silo - S01E02 - Holston's Pick" → "Holston's Pick".
fn episode_name(raw: &str) -> String {
    let t = raw.trim();
    let up = t.to_uppercase();
    let bytes = up.as_bytes();
    for i in 0..bytes.len().saturating_sub(3) {
        if bytes[i] == b'S' && bytes[i + 1].is_ascii_digit() {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() { j += 1; }
            if j < bytes.len() && bytes[j] == b'E' && bytes.get(j + 1).is_some_and(u8::is_ascii_digit) {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_digit() { j += 1; }
                let rest = t[j..].trim_start_matches(|c: char| c == ' ' || c == '-' || c == ':' || c == '.').trim();
                return if rest.is_empty() { t.to_string() } else { rest.to_string() };
            }
        }
    }
    t.to_string()
}

fn info_card(i: &Info, show: bool, quality: i32) -> Value {
    json!({ "key": format!("{}:{}", if show { "show" } else { "movie" }, i.tmdb), "title": i.title, "poster": i.poster, "backdrop": i.backdrop,
        "year": i.year, "rating": i.rating, "overview": i.overview, "tmdb": i.tmdb, "show": show, "network": i.network, "networkLogo": i.network_logo,
        "status": i.status, "quality": quality, "genres": i.genres })
}

// ---- your own media --------------------------------------------------------------------------------------------

struct Owned { card: Value, show: bool, tmdb: Option<i64>, own_key: String, files: Vec<Value> }

/// Your own titles, newest first: a film per file, a show per series with its episodes (the desktop's `ServerMedia`).
fn media_files(core: &Core) -> Vec<crate::media::MediaFile> {
    let mut files = core.media.as_ref().map(|media| media.list_full()).unwrap_or_default();
    if core.link.in_app() {
        let local_ids: HashSet<_> = files.iter().map(|f| f.id.clone()).collect();
        files.extend(core.api.remote_media.files(core).into_iter().filter(|f| !local_ids.contains(&f.id)));
    }
    files
}

fn owned(core: &Core) -> Vec<Owned> {
    let files = media_files(core);
    let mut groups: Vec<(String, Vec<&crate::media::MediaFile>)> = Vec::new();
    for f in &files {
        let key = if f.kind == "episode" { format!("show:{}", f.tmdb.map(|t| t.to_string()).unwrap_or_else(|| f.guess_title.to_lowercase())) }
            else { format!("own:{}", f.tmdb.map(|t| t.to_string()).unwrap_or_else(|| f.id.clone())) };
        match groups.iter_mut().find(|(k, _)| *k == key) { Some((_, g)) => g.push(f), None => groups.push((key, vec![f])) }
    }
    let mut out: Vec<(Owned, i64)> = groups.into_iter().map(|(key, mut group)| {
        group.sort_by_key(|f| (f.season.unwrap_or(0), f.episode.unwrap_or(0)));
        let f = group[0];
        let show = f.kind == "episode";
        let files: Vec<Value> = group.iter().map(|g| {
            let name = g.path.rsplit(['\\', '/']).next().unwrap_or("video.mkv");
            let label = if show { format!("S{} E{}", g.season.unwrap_or(1), g.episode.unwrap_or(0)) } else { name.to_string() };
            json!({ "id": g.id, "label": label, "season": g.season, "episode": g.episode, "name": g.ep_title, "still": g.still, "overview": g.ep_overview,
                "url": format!("/media/{}/{}", g.id, crate::search::enc(name).replace('+', "%20")), "mediaKey": format!("own:{}", g.id),
                "intro": g.intro, "credits": g.credits, "quality": quality(name), "sourceName": name, "added": g.added })
        }).collect();
        let title = f.title.clone().unwrap_or_else(|| f.guess_title.clone());
        let year = f.year.map(i64::from);
        let card = json!({ "key": format!("own-{key}"), "title": title, "poster": f.poster, "backdrop": f.backdrop, "year": year, "rating": f.rating,
            "overview": f.overview, "tmdb": f.tmdb, "show": show, "genres": f.genres, "added": group.iter().map(|g| g.added).max().unwrap_or(0), "mine": true });
        (Owned { card, show, tmdb: f.tmdb, own_key: own_key(&title, year), files }, group.iter().map(|g| g.added).max().unwrap_or(0))
    }).collect();
    out.sort_by_key(|(_, added)| -*added);
    out.into_iter().map(|(o, _)| o).collect()
}

fn own_playing(o: &Owned, f: &Value) -> Value {
    let name = f["name"].as_str().filter(|n| { let l = n.trim().to_lowercase(); !(l.starts_with("episode") || l.starts_with("ep")) || !l.chars().last().is_some_and(|c| c.is_ascii_digit()) });
    let title = if o.show { match name { Some(n) => format!("{} · {n}", f["label"].as_str().unwrap_or("")), None => f["label"].as_str().unwrap_or("").to_string() } }
        else { o.card["title"].as_str().unwrap_or("").to_string() };
    json!({ "url": f["url"], "title": title, "subtitle": o.show.then(|| o.card["title"].clone()), "mediaKey": f["mediaKey"],
        "intro": f["intro"], "credits": f["credits"] })
}

// ---- search, details -------------------------------------------------------------------------------------------

/// Search over the merged catalogue (both kinds), so server-only titles are found too and a title
/// present in both sources is one hit, not two. Capped per kind as before.
fn search(core: &Core, ix: &Index, q: &str) -> Value {
    let q = q.trim().to_lowercase();
    if q.is_empty() { return json!([]); }
    let owned_list = owned(core);
    let mut hits: Vec<Value> = Vec::new();
    for shows in [false, true] {
        let merged = merged_catalogue(ix, shows, &owned_list, None);
        let mut n = 0;
        for c in merged {
            if c["title"].as_str().unwrap_or("").to_lowercase().contains(&q) { hits.push(c); n += 1; if n == 60 { break; } }
        }
    }
    hits.sort_by(|a, b| {
        let starts = |c: &Value| !c["title"].as_str().unwrap_or("").to_lowercase().starts_with(&q);
        (starts(a), -(a["rating"].as_f64().unwrap_or(0.0) * 100.0) as i64).cmp(&(starts(b), -(b["rating"].as_f64().unwrap_or(0.0) * 100.0) as i64))
    });
    Value::Array(hits)
}

fn tmdb(core: &Core, path: &str, query: &str) -> Option<Value> {
    core.meta.tmdb(path, query, &core.tmdb_key()).and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(|v| v["success"] != json!(false))
}

/// TMDB's details as the title page shows them (the app's `TitleMeta`, with the same requests so the cache is shared).
fn details(core: &Core, show: bool, id: i64) -> Option<Value> {
    if id <= 0 { return None; }
    let o = if show { tmdb(core, &format!("tv/{id}"), "append_to_response=aggregate_credits,images,content_ratings,recommendations,reviews,external_ids&include_image_language=en,null")? }
        else { tmdb(core, &format!("movie/{id}"), "append_to_response=credits,images,release_dates,recommendations,reviews&include_image_language=en,null")? };
    let s = |v: &Value| v.as_str().filter(|x| !x.trim().is_empty()).map(String::from);
    let mut logos: Vec<&Value> = o["images"]["logos"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    logos.sort_by(|a, b| {
        let en = |x: &Value| if x["iso_639_1"] == "en" { 0 } else { 1 };
        (en(a), -(a["vote_average"].as_f64().unwrap_or(0.0) * 1000.0) as i64).cmp(&(en(b), -(b["vote_average"].as_f64().unwrap_or(0.0) * 1000.0) as i64))
    });
    let logo = logos.first().and_then(|l| l["file_path"].as_str()).map(|p| p.replace(".svg", ".png")).and_then(|p| img(Some(&p), "w500"));
    let person = |p: &Value, role: Option<String>| -> Option<Value> {
        Some(json!({ "id": p["id"].as_i64()?, "name": p["name"].as_str()?, "role": role, "photo": img(p["profile_path"].as_str(), "w185") }))
    };
    let cast: Vec<Value> = if show { o["aggregate_credits"]["cast"].as_array() } else { o["credits"]["cast"].as_array() }.into_iter().flatten().take(20)
        .filter_map(|p| person(p, if show { s(&p["roles"][0]["character"]) } else { s(&p["character"]) })).collect();
    let crew: Vec<Value> = if show { o["created_by"].as_array().into_iter().flatten().filter_map(|p| person(p, Some("Created by".into()))).collect() }
        else {
            let mut seen = HashSet::new();
            o["credits"]["crew"].as_array().into_iter().flatten().filter(|c| matches!(c["job"].as_str(), Some("Director" | "Screenplay" | "Writer")))
                .filter(|c| seen.insert((c["id"].as_i64(), c["job"].as_str().map(String::from)))).take(6).filter_map(|c| person(c, s(&c["job"]))).collect()
        };
    let reference = |e: &Value, movie: bool| -> Option<Value> {
        let title = e[if movie { "title" } else { "name" }].as_str()?;
        Some(json!({ "tmdb": e["id"].as_i64()?, "movie": movie, "title": title,
            "year": e[if movie { "release_date" } else { "first_air_date" }].as_str().and_then(|d| d.get(..4)).and_then(|y| y.parse::<i64>().ok()),
            "poster": img(e["poster_path"].as_str(), "w342"), "rating": e["vote_average"].as_f64().filter(|r| *r > 0.0) }))
    };
    let recommendations: Vec<Value> = o["recommendations"]["results"].as_array().into_iter().flatten().filter_map(|e| reference(e, !show)).collect();
    let certification = {
        let results = if show { &o["content_ratings"]["results"] } else { &o["release_dates"]["results"] };
        let by = |c: &str| results.as_array().into_iter().flatten().find(|r| r["iso_3166_1"] == c).and_then(|r| if show { s(&r["rating"]) } else {
            r["release_dates"].as_array().into_iter().flatten().filter_map(|d| s(&d["certification"])).next() });
        by("AU").or_else(|| by("US")).or_else(|| by("GB"))
    };
    let avg = o["vote_average"].as_f64().unwrap_or(6.5);
    let review = o["reviews"]["results"].as_array().into_iter().flatten().filter(|r| r["content"].as_str().is_some_and(|c| c.len() > 80))
        .min_by_key(|r| (r["author_details"]["rating"].as_f64().map(|x| (x - avg).abs()).unwrap_or(5.0) * 1000.0) as i64)
        .map(|r| json!({ "author": r["author"], "text": r["content"], "rating": r["author_details"]["rating"] }));
    let (collection_name, collection) = if show { (None, vec![]) } else {
        match o["belongs_to_collection"]["id"].as_i64().and_then(|c| tmdb(core, &format!("collection/{c}"), "")) {
            Some(c) => {
                let mut parts: Vec<Value> = c["parts"].as_array().into_iter().flatten().filter_map(|e| reference(e, true)).collect();
                parts.sort_by_key(|p| p["year"].as_i64().unwrap_or(9999));
                (s(&o["belongs_to_collection"]["name"]), parts)
            }
            None => (None, vec![]),
        }
    };
    let next = show.then(|| {
        let n = &o["next_episode_to_air"];
        let se = match (n["season_number"].as_i64(), n["episode_number"].as_i64()) { (Some(a), Some(b)) => Some(format!("S{a} E{b}")), _ => None };
        [se, s(&n["air_date"])].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }).filter(|x| !x.is_empty());
    let status = show.then(|| match o["status"].as_str() { Some("Returning Series") => "Returning", Some("Ended") => "Ended", Some("Canceled") => "Cancelled",
        Some("In Production") => "In production", Some(x) => x, None => "" }.to_string()).filter(|x| !x.is_empty());
    Some(json!({
        "tmdb": id, "movie": !show, "title": s(&o[if show { "name" } else { "title" }]), "logo": logo,
        "backdrop": img(o["backdrop_path"].as_str(), "w1280"), "poster": img(o["poster_path"].as_str(), "w500"),
        "year": o[if show { "first_air_date" } else { "release_date" }].as_str().and_then(|d| d.get(..4)).and_then(|y| y.parse::<i64>().ok()),
        "tagline": s(&o["tagline"]), "overview": s(&o["overview"]), "ageRating": certification,
        "runtime": if show { o["episode_run_time"][0].as_i64() } else { o["runtime"].as_i64().filter(|r| *r > 0) },
        "tmdbScore": o["vote_average"].as_f64().filter(|v| *v > 0.0), "votes": o["vote_count"],
        "genres": o["genres"].as_array().into_iter().flatten().filter_map(|g| s(&g["name"])).collect::<Vec<_>>(),
        "cast": cast, "crew": crew,
        "imdb": if show { s(&o["external_ids"]["imdb_id"]) } else { s(&o["imdb_id"]) }.filter(|i| i.starts_with("tt")),
        "collectionName": collection_name, "collection": collection, "recommendations": recommendations, "review": review,
        "status": status, "nextEpisode": next,
        "networks": o["networks"].as_array().into_iter().flatten().filter_map(|n| s(&n["name"])).collect::<Vec<_>>(),
        "seasons": o["number_of_seasons"],
    }))
}

fn season(core: &Core, id: &str, n: &str) -> Value {
    let (Ok(id), Ok(n)) = (id.parse::<i64>(), n.parse::<i64>()) else { return json!([]) };
    let Some(o) = tmdb(core, &format!("tv/{id}/season/{n}"), "") else { return json!([]) };
    Value::Array(o["episodes"].as_array().into_iter().flatten().filter_map(|e| Some(json!({ "season": n, "episode": e["episode_number"].as_i64()?,
        "name": e["name"], "overview": e["overview"].as_str().filter(|x| !x.trim().is_empty()), "still": img(e["still_path"].as_str(), "w300"),
        "airDate": e["air_date"], "runtime": e["runtime"] }))).collect())
}

fn scores(core: &Core, imdb: &str) -> Value {
    let key = core.link.synced(|s| s.settings.get("omdbKey").and_then(Value::as_str).unwrap_or("").trim().to_string());
    let Some(o) = core.meta.omdb(imdb, &key).and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return Value::Null };
    if o["Response"] == "False" { return Value::Null; }
    let na = |v: &Value| v.as_str().filter(|x| *x != "N/A").map(String::from);
    let rt = o["Ratings"].as_array().into_iter().flatten().find(|r| r["Source"] == "Rotten Tomatoes").and_then(|r| na(&r["Value"]));
    json!({ "imdb": na(&o["imdbRating"]), "imdbVotes": na(&o["imdbVotes"]), "rottenTomatoes": rt, "metacritic": na(&o["Metascore"]) })
}

// ---- the join ----------------------------------------------------------------------------------------------------

fn build(core: &Core) -> Index {
    let logins: Vec<Login> = core.link.synced(|s| s.playlists.iter().filter_map(|(uid, p)| {
        let t = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        if t("kind") != "XTREAM" || p.get("enabled").and_then(Value::as_bool) == Some(false) { return None; }
        Some(Login { uid: uid.clone(), url: t("url").trim_end_matches('/').to_string(), user: t("username"), pass: t("password"), agent: t("userAgent"), name: t("name") })
    }).collect());
    let mut ix = Index { logins: vec![], films: HashMap::new(), shows: HashMap::new(), movies: HashMap::new(), tv: HashMap::new(),
        by_stream: HashMap::new(), by_series: HashMap::new(), movie_order: vec![], show_order: vec![] };
    let split = |g: Option<String>| g.map(|g| g.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    core.matcher.with_db(|db| {
        if let Ok(mut st) = db.prepare("SELECT tmdbId, title, year, posterUrl, backdropUrl, synopsis, genres, rating FROM canonical_movies") {
            let rows = st.query_map([], |r| Ok(Info { tmdb: r.get(0)?, title: r.get(1)?, year: r.get(2)?, poster: r.get(3)?, backdrop: r.get(4)?,
                overview: r.get(5)?, genres: split(r.get(6)?), rating: r.get(7)?, ..Default::default() }));
            if let Ok(rows) = rows { for i in rows.flatten() { ix.movies.insert(i.tmdb, i); } }
        }
        if let Ok(mut st) = db.prepare("SELECT tmdbId, title, year, posterUrl, backdropUrl, synopsis, genres, rating, network, networkLogo, status FROM canonical_shows WHERE validated = 1 AND title IS NOT NULL") {
            let rows = st.query_map([], |r| {
                let status: Option<String> = r.get(10)?;
                Ok(Info { tmdb: r.get(0)?, title: r.get(1)?, year: r.get(2)?, poster: r.get(3)?, backdrop: r.get(4)?, overview: r.get(5)?,
                    genres: split(r.get(6)?), rating: r.get(7)?, network: r.get(8)?, network_logo: r.get(9)?,
                    status: status.map(|s| match s.as_str() { "Ended" => "Ended", "Canceled" => "Cancelled", _ => "Running" }.to_string()) })
            });
            if let Ok(rows) = rows { for i in rows.flatten() { ix.tv.insert(i.tmdb, i); } }
        }
    });
    for (n, l) in logins.iter().enumerate() {
        let source = crate::provider::source_key("XTREAM", &l.url, &l.user);
        let matches: HashMap<String, i64> = core.matcher.with_db(|db| {
            let mut out = HashMap::new();
            if let Ok(mut st) = db.prepare("SELECT streamId, tmdbId FROM movie_identity_matches WHERE source = ? AND tmdbId IS NOT NULL AND confidence >= 0.95") {
                if let Ok(rows) = st.query_map([&source], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) { out.extend(rows.flatten()); }
            }
            out
        });
        if let Some(rows) = core.provider.file(&source, "get_vod_streams").and_then(|p| std::fs::File::open(p).ok())
            .and_then(|f| serde_json::from_reader::<_, Vec<VodRow>>(std::io::BufReader::with_capacity(1 << 20, f)).ok()) {
            for r in rows {
                let stream = text(&r.stream_id);
                let Some(&tmdb) = matches.get(&stream) else { continue };
                if !ix.movies.contains_key(&tmdb) { continue; }
                let ext = Some(text(&r.container_extension)).filter(|e| !e.is_empty()).unwrap_or_else(|| "mp4".into());
                ix.by_stream.insert((n, stream.clone()), tmdb);
                let name = text(&r.name);
                ix.films.entry(tmdb).or_default().push(FilmCopy { login: n, stream, ext, quality: quality(&name), added: num(&r.added), name });
            }
        }
        if let Some(rows) = core.provider.file(&source, "get_series").and_then(|p| std::fs::File::open(p).ok())
            .and_then(|f| serde_json::from_reader::<_, Vec<SeriesRow>>(std::io::BufReader::with_capacity(1 << 20, f)).ok()) {
            for r in rows {
                let series = text(&r.series_id);
                let name = text(&r.name);
                let tmdb = num(&r.tmdb);
                let known = (tmdb > 0 && ix.tv.contains_key(&tmdb)).then_some(tmdb);
                ix.by_series.insert((n, series.clone()), (known, name.clone(), Some(text(&r.cover)).filter(|c| c.starts_with("http"))));
                if let Some(t) = known { ix.shows.entry(t).or_default().push(ShowCopy { login: n, series, quality: quality(&name), added: num(&r.last_modified) }); }
            }
        }
    }
    ix.logins = logins;
    let mut m: Vec<i64> = ix.films.keys().copied().collect();
    m.sort_by(|a, b| ix.movies[a].title.to_lowercase().cmp(&ix.movies[b].title.to_lowercase()).then(a.cmp(b)));
    let mut s: Vec<i64> = ix.shows.keys().copied().collect();
    s.sort_by(|a, b| ix.tv[a].title.to_lowercase().cmp(&ix.tv[b].title.to_lowercase()).then(a.cmp(b)));
    ix.movie_order = m;
    ix.show_order = s;
    ix
}

#[cfg(test)]
mod browse_tests {
    use super::*;

    fn login(uid: &str) -> Login {
        Login { uid: uid.into(), url: String::new(), user: String::new(), pass: String::new(), agent: String::new(), name: uid.into() }
    }

    fn info(tmdb: i64, title: &str, year: i64) -> Info {
        Info { tmdb, title: title.into(), year: Some(year), ..Default::default() }
    }

    fn owned_item(title: &str, year: i64, tmdb: Option<i64>, added: i64) -> Owned {
        Owned {
            card: json!({ "key": format!("own-{title}"), "title": title, "poster": null, "backdrop": null, "year": year, "show": false, "added": added }),
            show: false, tmdb, own_key: own_key(title, Some(year)), files: vec![],
        }
    }

    fn fixture() -> (Index, Vec<Owned>) {
        let mut ix = Index {
            logins: vec![login("pl-a"), login("pl-b")],
            films: HashMap::new(), shows: HashMap::new(),
            movies: HashMap::new(), tv: HashMap::new(),
            by_stream: HashMap::new(), by_series: HashMap::new(),
            movie_order: vec![1, 2, 3], show_order: vec![],
        };
        ix.movies.insert(1, info(1, "Alpha", 2001));
        ix.movies.insert(2, info(2, "Beta", 2002));
        ix.movies.insert(3, info(3, "Gamma", 2003));
        ix.films.insert(1, vec![FilmCopy { login: 0, stream: "s1".into(), ext: "mkv".into(), quality: 300, added: 100, name: String::new() }]);
        ix.films.insert(2, vec![
            FilmCopy { login: 0, stream: "s2".into(), ext: "mkv".into(), quality: 300, added: 200, name: String::new() },
            FilmCopy { login: 1, stream: "s2b".into(), ext: "mkv".into(), quality: 400, added: 300, name: String::new() },
        ]);
        ix.films.insert(3, vec![FilmCopy { login: 1, stream: "s3".into(), ext: "mkv".into(), quality: 300, added: 50, name: String::new() }]);
        let owned_list = vec![
            owned_item("Alpha", 2001, Some(1), 999),   // same TMDB as provider film 1
            owned_item("Beta", 2002, None, 888),       // matches film 2 by title+year only
            owned_item("Delta", 2004, None, 777),      // server-only
        ];
        (ix, owned_list)
    }

    #[test]
    fn merged_dedupes_by_tmdb_and_title_key() {
        let (ix, owned_list) = fixture();
        let all = merged_catalogue(&ix, false, &owned_list, None);
        assert_eq!(all.len(), 4, "3 provider + 1 server-only, no duplicates: {all:?}");
        let by_title = |t: &str| all.iter().find(|c| c["title"] == t).unwrap().clone();
        assert_eq!(by_title("Alpha")["owned"], true);
        assert_eq!(by_title("Alpha")["playlists"], true);
        assert_eq!(by_title("Alpha")["added"], 100, "provider copy added, not the owned file's");
        assert_eq!(by_title("Beta")["owned"], true, "title+year fallback match");
        assert_eq!(by_title("Beta")["quality"], 400, "best copy across playlists");
        assert_eq!(by_title("Delta")["owned"], true);
        assert_eq!(by_title("Delta")["playlists"], false);
    }

    #[test]
    fn playlist_filter_restricts_copies() {
        let (ix, owned_list) = fixture();
        let only_b = merged_catalogue(&ix, false, &owned_list, Some("pl-b"));
        let titles: Vec<&str> = only_b.iter().map(|c| c["title"].as_str().unwrap()).collect();
        assert!(titles.contains(&"Beta") && titles.contains(&"Gamma"), "{titles:?}");
        let alpha = only_b.iter().find(|c| c["title"] == "Alpha").unwrap();
        assert_eq!(alpha["playlists"], false, "excluded playlist copy leaves the owned card server-only");
        assert_eq!(alpha["owned"], true);
        assert_eq!(only_b.iter().find(|c| c["title"] == "Beta").unwrap()["quality"], 400);
    }

    #[test]
    fn page_scopes_searches_sorts_and_paginates() {
        let (ix, owned_list) = fixture();
        let all = merged_catalogue(&ix, false, &owned_list, None);
        let server = browse_page(all.clone(), "server", "", "", "title", 0, 200);
        assert_eq!(server["total"], 3);
        let found = browse_page(all.clone(), "all", "amm", "", "title", 0, 200);
        assert_eq!(found["total"], 1);
        assert_eq!(found["items"][0]["title"], "Gamma");
        let recent = browse_page(all.clone(), "all", "", "", "recent", 0, 2);
        assert_eq!(recent["total"], 4);
        assert_eq!(recent["items"].as_array().unwrap().len(), 2);
        assert_eq!(recent["items"][0]["title"], "Delta", "server item keeps its own added");
        let second = browse_page(all, "all", "", "", "title", 3, 200);
        assert_eq!(second["items"][0]["title"], "Gamma");
    }
}
