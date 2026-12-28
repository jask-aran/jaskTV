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
//!    records the phone and TV sync), and so do your own files', so every device resumes at the same place.
//!
//! The playlists' film and series lists are read from core's cached copies (provider.rs) and joined with core's TMDB
//! matches (matcher.rs) in the background; a request reads the latest join and never waits for it.

use crate::Core;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) mod gate;
mod addons;
mod jellyfin;
mod live;
mod live_look;
mod live_pages;
mod manage;
mod remote_media;
mod servers;
mod source_policy;
mod sources;
use gate::{Kind, Lease, Leave, GATE};
use source_policy::SourcePolicy;
mod warm;
mod whats_on;

pub struct Api {
    /// The core this belongs to, for answers given from a thread of their own (set by `run`).
    core: std::sync::OnceLock<std::sync::Weak<Core>>,
    live: live::Guide,
    whats_on: whats_on::WhatsOn,
    live_pages: live_pages::Pages,
    addons: addons::Addons,
    jellyfin: jellyfin::Jellyfin,
    remote_media: remote_media::RemoteMedia,
    warm: warm::Warmer,
    /// Whether the index was built with everything it's made from: false while a device that just signed in gets it.
    whole: AtomicBool,
    /// What isn't here yet is only the newest: the device was off for a day or more.
    late: AtomicBool,
    /// The sign-in that is getting it, and since when.
    begun: Mutex<(u64, Instant)>,
    series_loads: crate::flight::Flights<Arc<Value>>,
    /// Files whose details are being read for a page: whoever else asks meanwhile shares the answer.
    probe_loads: crate::flight::Flights<Value>,
    index: RwLock<Option<Arc<Index>>>,
    /// When the catalogue was last asked for (ms); whether it was put away since; what it was made from; and what wakes
    /// the loop that keeps it.
    asked: std::sync::atomic::AtomicI64,
    away: AtomicBool,
    filed: Mutex<Option<u64>>,
    turning: Mutex<()>,
    turn: std::sync::Condvar,
    building: AtomicBool,
    index_wait: Mutex<()>,
    index_cv: Condvar,
    dir: PathBuf,
    /// First-view responses for the main pages, served before the catalogue index is ready.
    views: crate::cache::ViewCache,
    /// Saved positions of your own files (key "own:<file id>"): {"p", "d", "t"} in ms.
    own: Mutex<serde_json::Map<String, Value>>,
    /// Fingerprint-detected intro/credits by media key ({"intro", "credits"}), from prints clients
    /// sent during playback; the ranges also sync as "sk" records when signed in.
    skips: Mutex<HashMap<String, Value>>,
    /// An idle fingerprint pass is running (see idle_skips).
    skips_busy: AtomicBool,
    /// Until when the idle detection rests, and the last play it knew of (see `idle_skips`).
    skips_rest: Mutex<Option<(Instant, u64)>>,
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
    /// Episodes the idle pass couldn't open, and when.
    idle_dead: Mutex<HashMap<String, Instant>>,
    rankings: Mutex<HashMap<&'static str, (Instant, Arc<Vec<(&'static str, Vec<i64>)>>)>>,
    series: Mutex<HashMap<String, (Instant, Arc<Value>)>>,
    series_refreshes: Arc<Mutex<HashMap<String, Instant>>>,
    /// What ffprobe said about a media key's file: {duration, video, audio, width, height}.
    probes: Mutex<HashMap<String, Value>>,
    /// Where a provider URL redirects to, for a few minutes: each request ffmpeg makes to the provider's own URL is
    /// two round trips (the redirect, then the file), and a seek in an MKV makes about six requests.
    redirects: Mutex<HashMap<String, (Instant, String)>>,
    /// Providers (scheme and host) that send files themselves instead of redirecting: asking them where one is takes
    /// the account's stream for a moment, and the player would be refused.
    straight: Mutex<HashSet<String>>,
    /// The torrents the last searches found, by source key (sources.rs).
    torrents: Mutex<HashMap<String, sources::Torrent>>,
    /// Provider files' sizes in bytes, by media key (asked once: a one-byte range request).
    sizes: Mutex<HashMap<String, u64>>,
    /// The derived owned catalogue (see owned_snapshot), keyed by the source revisions it was built
    /// from: rebuilt only when local media, Jellyfin, remote media or probe dimensions change.
    owned_cache: Mutex<Option<(OwnedRevs, Arc<Vec<Owned>>)>>,
    /// Serializes snapshot rebuilds (single-flight); only ever held by the one rebuilding thread.
    owned_build: Mutex<()>,
    probes_rev: AtomicU64,
    owned_calls: AtomicU64,
    owned_hits: AtomicU64,
    owned_debug: bool,
}

struct PcmJob {
    link: Arc<crate::link::Link>,
    key: String,
    duration: f64,
    head: bool,
    from: f64,
    samples: Vec<f32>,
    idle: bool,
}

/// One classified PCM segment's coverage: [from, end] seconds and whether it was complete.
#[derive(Clone)]
struct ModelSeg {
    from: f64,
    end: f64,
    complete: bool,
}

#[derive(Clone)]
struct Login {
    uid: String,
    url: String,
    user: String,
    pass: String,
    agent: String,
    name: String,
}

/// One playlist's copy of a film; `name` is the provider's own title for it ("4K | HDR | Title (2025) MULTI"), whose tags say which version it is.
struct FilmCopy {
    login: usize,
    stream: String,
    ext: String,
    quality: i32,
    added: i64,
    name: String,
}
struct ShowCopy {
    login: usize,
    series: String,
    quality: i32,
    added: i64,
}

#[derive(Clone, Default)]
struct Info {
    tmdb: i64,
    title: String,
    year: Option<i64>,
    poster: Option<String>,
    backdrop: Option<String>,
    overview: Option<String>,
    genres: Vec<String>,
    rating: Option<f64>,
    network: Option<String>,
    network_logo: Option<String>,
    status: Option<String>,
    original_language: Option<String>,
    nsfw: bool,
    search_title: String,
    owned_key: String,
}

struct Index {
    /// `index_fingerprint` of the inputs this index was built or loaded from. A rebuild whose
    /// fingerprint matches the published index's is skipped (see `rebuild`), and warm passes
    /// memoise on it rather than on the `Arc` identity (see warm.rs): both stay stable across
    /// rebuilds of unchanged inputs, which a fresh `Arc` per rebuild never is.
    fingerprint: u64,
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

/// Shelves made from a playlist's own words, for a home nobody ranks: what came last, this year's, and what is rated
/// well. No title is in two of them.
fn own_shelves(ix: &Index, shows: bool, year: i64) -> Vec<(&'static str, String, Vec<i64>)> {
    const EACH: usize = 18;
    let (order, infos) = if shows { (&ix.show_order, &ix.tv) } else { (&ix.movie_order, &ix.movies) };
    let added = |id: &i64| if shows { ix.shows.get(id).and_then(|c| c.iter().map(|c| c.added).max()) } else { ix.films.get(id).and_then(|c| c.iter().map(|c| c.added).max()) }.unwrap_or(0);
    let shown: Vec<(i64, i64, &Info)> = order.iter().filter_map(|id| Some((*id, added(id), infos.get(id)?))).filter(|(_, _, i)| i.poster.is_some() && !i.nsfw).collect();
    let mut used = HashSet::new();
    let mut take = |mut all: Vec<(i64, i64)>| -> Vec<i64> {
        all.sort_unstable_by_key(|(_, by)| -*by);
        all.into_iter().map(|(id, _)| id).filter(|id| used.insert(*id)).take(EACH).collect()
    };
    let recent = take(shown.iter().map(|(id, at, _)| (*id, *at)).collect());
    let new = take(shown.iter().filter(|(_, _, i)| i.year == Some(year)).map(|(id, at, _)| (*id, *at)).collect());
    // A ten is one person's vote.
    let good = take(shown.iter().filter(|(_, _, i)| i.year.is_some_and(|y| y >= year - 5)).filter_map(|(id, _, i)| Some((*id, (i.rating.filter(|r| (6.5..9.4).contains(r))? * 1000.0) as i64))).collect());
    vec![("added", "Recently added".into(), recent), ("year", format!("New in {year}"), new), ("rated", "Highly rated".into(), good)]
}

#[derive(Deserialize)]
struct VodRow {
    #[serde(default)]
    name: Value,
    #[serde(default)]
    stream_id: Value,
    #[serde(default)]
    container_extension: Value,
    #[serde(default)]
    added: Value,
}
/// What a playlist itself says of a film or a show, read only where TMDB hasn't said it.
#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
struct Words {
    name: Value,
    stream_id: Value,
    series_id: Value,
    container_extension: Value,
    added: Value,
    last_modified: Value,
    tmdb: Value,
    stream_icon: Value,
    cover: Value,
    backdrop_path: Value,
    plot: Value,
    genre: Value,
    rating: Value,
    is_adult: Value,
}

/// Titles whose playlist gives them no TMDB id go by one from here on up, made of their name. TMDB has none so high.
const MADE_UP: i64 = 1 << 44;

/// The tag a provider puts before a name: "4K-SC" of "4K-SC - A Film". Capitals and digits, and no space.
fn tag(raw: &str) -> Option<(&str, &str)> {
    let (tag, rest) = raw.trim_start().split_once(" - ")?;
    let short = tag.len() <= 10 && tag.bytes().any(|b| b.is_ascii_uppercase()) && tag.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b"-+=/|".contains(&b));
    (short && !rest.trim().is_empty()).then_some((tag, rest))
}

/// "EN - Get Smart (1965) (US)" as its title and its year.
fn name_and_year(raw: &str) -> (String, Option<i64>) {
    let whole = clean_title(tag(raw).map_or(raw, |(_, rest)| rest));
    let year = whole.match_indices('(').find_map(|(i, _)| {
        let inside = whole[i + 1..].split(')').next()?.trim();
        Some((i, inside.parse::<i64>().ok().filter(|y| inside.len() == 4 && (1880..=2100).contains(y))?))
    });
    match year {
        Some((i, y)) if !whole[..i].trim().is_empty() => (whole[..i].trim().to_string(), Some(y)),
        _ => (whole, None),
    }
}

impl Words {
    /// The title as the playlist has it. None without a name.
    fn info(&self, show: bool) -> Option<Info> {
        let (title, year) = name_and_year(&text(&self.name));
        if title.is_empty() {
            return None;
        }
        let tmdb = num(&self.tmdb);
        let tmdb = if tmdb > 0 && tmdb < MADE_UP { tmdb } else {
            use sha2::{Digest, Sha256};
            let sum = Sha256::digest(format!("{show}|{}|{year:?}", title.to_lowercase()).as_bytes());
            MADE_UP + (u64::from_be_bytes(sum[..8].try_into().unwrap()) % (1 << 40)) as i64
        };
        let picture = |v: &Value| Some(text(v.as_array().and_then(|a| a.first()).unwrap_or(v))).filter(|u| u.starts_with("http"));
        let words = |v: &Value| Some(text(v).trim().to_string()).filter(|t| !t.is_empty());
        Some(Info {
            tmdb, title, year,
            poster: picture(if show { &self.cover } else { &self.stream_icon }),
            backdrop: picture(&self.backdrop_path),
            overview: words(&self.plot),
            genres: text(&self.genre).split([',', '/']).map(|g| g.trim().to_string()).filter(|g| !g.is_empty()).take(4).collect(),
            rating: text(&self.rating).parse::<f64>().ok().filter(|r| *r > 0.0 && *r <= 10.0),
            nsfw: num(&self.is_adult) == 1 || tag(&text(&self.name)).is_some_and(|(t, _)| t.contains("XXX")),
            ..Default::default()
        })
    }
}

#[derive(Deserialize)]
struct SeriesRow {
    #[serde(default)]
    name: Value,
    #[serde(default)]
    series_id: Value,
    #[serde(default)]
    tmdb: Value,
    #[serde(default)]
    last_modified: Value,
    #[serde(default)]
    cover: Value,
}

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
    let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else {
        return err("expected a playlist");
    };
    let kind = v["kind"].as_str().unwrap_or("XTREAM").trim().to_uppercase();
    if !matches!(kind.as_str(), "XTREAM" | "M3U" | "STALKER") {
        return err("unknown playlist kind");
    }
    let text = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let mut url = text("url");
    if url.is_empty() {
        return err("Enter the playlist address");
    }
    if !url.to_lowercase().starts_with("http://") && !url.to_lowercase().starts_with("https://") {
        url = format!("http://{url}");
    }
    if kind == "XTREAM" {
        for cut in [
            "/player_api.php",
            "/panel_api.php",
            "/get.php",
            "/xmltv.php",
        ] {
            url = url.split(cut).next().unwrap_or(&url).to_string();
        }
    }
    let url = url.trim_end_matches('/').to_string();
    let (username, password, mac) = (text("username"), text("password"), text("macAddress"));
    let ua = {
        let u = text("userAgent");
        if u.is_empty() {
            "OpenTV/0.1 (Android)".to_string()
        } else {
            u
        }
    };
    let probe_err = |e: ureq::Error| match e {
        ureq::Error::Status(code, _) => format!("the provider answered HTTP {code}"),
        ureq::Error::Transport(t) => format!("couldn't reach it ({})", t.kind()),
    };
    let agent = |secs: u64| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(secs))
            .timeout(Duration::from_secs(secs))
            .user_agent(&ua)
            .build()
    };
    match kind.as_str() {
        "XTREAM" => {
            if username.is_empty() || password.is_empty() {
                return err("Enter the Xtream username and password");
            }
            let check = format!(
                "{url}/player_api.php?username={}&password={}",
                crate::search::enc(&username),
                crate::search::enc(&password)
            );
            match agent(10).get(&check).call() {
                Ok(r) => {
                    let ok = r
                        .into_json::<Value>()
                        .is_ok_and(|j| j.get("user_info").is_some());
                    if !ok {
                        return err("the provider didn't accept that login");
                    }
                }
                Err(e) => return (400, json!({ "error": probe_err(e) })),
            }
        }
        "M3U" => match agent(15).get(&url).call() {
            Ok(r) => {
                use std::io::Read as _;
                // As bytes: the cut can fall inside a letter, and older lists aren't UTF-8.
                let mut head = Vec::new();
                let _ = r.into_reader().take(4096).read_to_end(&mut head);
                let head = String::from_utf8_lossy(&head);
                if !head.trim_start_matches(|c: char| c == '\u{feff}' || c.is_whitespace()).to_lowercase().starts_with("#extm3u") {
                    return err("that isn't an M3U playlist");
                }
            }
            Err(e) => return (400, json!({ "error": probe_err(e) })),
        },
        _ => {
            if mac.is_empty() {
                return err("Enter the MAC address");
            }
            if !core.provider.stalker_handshake_ok(&url, &mac, &ua) {
                return err("the portal didn't accept that MAC");
            }
        }
    }
    let name = {
        let n = text("name");
        if !n.is_empty() {
            n
        } else {
            url.split("://")
                .nth(1)
                .and_then(|r| r.split('/').next())
                .filter(|h| !h.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if kind == "M3U" {
                        "Playlist".into()
                    } else {
                        "Provider".into()
                    }
                })
        }
    };
    let opt = |s: &str| {
        if s.is_empty() {
            Value::Null
        } else {
            Value::String(s.to_string())
        }
    };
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
    let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else {
        return err("expected {enabled}");
    };
    let Some(enabled) = v["enabled"].as_bool() else {
        return err("expected {enabled}");
    };
    let Some(mut p) = core.link.synced(|s| s.playlists.get(uid).cloned()) else {
        return err("no such playlist");
    };
    p["enabled"] = json!(enabled);
    match core.link.put_record("pl", uid, p) {
        Ok(()) => (200, json!({ "ok": true })),
        Err(e) => (400, json!({ "error": e })),
    }
}

fn remove_playlist(core: &Core, uid: &str) -> (u16, Value) {
    match core.link.remove_and_share("pl", uid, |_| {}) {
        Ok(()) => (200, json!({ "ok": true })),
        Err(e) => (400, json!({ "error": e })),
    }
}

/// Settings a client enrols into sync: one record per key, so devices changing different
/// settings never collide (the app's st collection, written through core).
const ENROLLED_KEYS: [&str; 9] = [
    "desktop.uiScale",
    "desktop.subtitles",
    "desktop.sourceHeight",
    "desktop.audioLanguage",
    "pinHash",
    "hiddenCategories",
    // What Live TV shows: country codes, sport keys and teams, as lists.
    "liveRegions",
    "followedSports",
    "followedTeams",
];

/// The API keys' state for a client's settings (set or not, last four — never the key itself),
/// plus the enrolled values a client applies into its own prefs.
fn settings_view(core: &Core) -> Value {
    core.link.synced(|s| {
        let masked = |k: &str| {
            let v = s
                .settings
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let last4: String = v
                .chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            json!({ "set": !v.is_empty(), "last4": last4 })
        };
        let mut values = serde_json::Map::new();
        for k in ENROLLED_KEYS {
            if let Some(v) = s.settings.get(k) {
                values.insert(k.to_string(), v.clone());
            }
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
        let result = if clear {
            core.link.remove_and_share("st", k, |_| {})
        } else {
            core.link.put_record("st", k, val.clone())
        };
        if let Err(e) = result {
            return (400, json!({ "error": e }));
        }
    }
    (200, settings_view(core))
}

pub(crate) fn no_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    } // CREATE_NO_WINDOW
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
    // A range from another device's record may be backwards.
    prints.get(a..b.min(prints.len()).min(a.saturating_add(max_frames))).map(<[u32]>::to_vec).unwrap_or_default()
}

/// Seconds of head (from 0) the idle pass fingerprints for an episode of `duration` seconds:
/// 40%, at most 10 minutes — the same lengths client taps use, so completeness is judged alike.
fn expected_head_len(duration: f64) -> f64 {
    (duration * 0.4).min(600.0)
}

/// Seconds of tail (to the end) the idle pass fingerprints, as `expected_head_len` for the tail.
fn expected_tail_len(duration: f64) -> f64 {
    (duration * 0.3).min(360.0)
}

/// Whether stored prints cover the expected head for `duration` (10% slack for decoder priming
/// and `-t` granularity). Judged against the episode's own length, so a short episode's complete
/// head is not forever "missing" under an absolute threshold — which made the idle pass refetch
/// it on every pass. Without a duration, the historical absolute thresholds stand.
fn head_prints_complete(p: &crate::skips::Prints, duration: f64) -> bool {
    if duration > 0.0 {
        p.head.len() as f64 >= expected_head_len(duration) / crate::skips::STEP * 0.9 - 2.0
    } else {
        p.head.len() >= 1200
    }
}

fn tail_prints_complete(p: &crate::skips::Prints, duration: f64) -> bool {
    if duration > 0.0 {
        p.tail.len() as f64 >= expected_tail_len(duration) / crate::skips::STEP * 0.9 - 2.0
    } else {
        p.tail.len() >= 800
    }
}

/// Whether one PCM segment [from, seg_end] is a complete classification pass for its field: a
/// head from the episode start reaching the expected head length, or a tail starting at or
/// before the expected tail start and reaching the episode end (15 s slack). Only complete
/// segments may permanently settle a field (see `classify_pcm`); anything shorter is partial
/// coverage whose proposals a later, wider segment may refine.
fn segment_complete(head: bool, from: f64, seg_end: f64, duration: f64) -> bool {
    if head {
        if from > 3.0 {
            return false;
        }
        if duration > 0.0 {
            seg_end >= expected_head_len(duration) - 15.0
        } else {
            seg_end - from >= 585.0
        }
    } else if duration > 0.0 {
        from <= duration - expected_tail_len(duration) + 15.0 && seg_end >= duration - 15.0
    } else {
        false
    }
}

/// The TMDB show id a provider episode key ("ep|<uid>|<series>/<ep>") resolves to in this index.
fn tmdb_of_ep_key(ix: &Index, key: &str) -> Option<i64> {
    let rest = key.strip_prefix("ep|")?;
    let (uid, series_ep) = rest.split_once('|')?;
    let (series, _) = series_ep.split_once('/')?;
    let login = ix.logins.iter().position(|l| l.uid == uid)?;
    ix.by_series
        .get(&(login, series.to_string()))
        .and_then(|v| v.0)
}

/// A stable short id for a media key's stored prints (the key itself has separators unfit for filenames).
fn print_id(key: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(key.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}
fn num(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The app's quality rank from a provider name: 8K 500, 4K 400, HD 200, SD 100.
fn quality(name: &str) -> i32 {
    let n = name.to_uppercase();
    let has = |t: &str| {
        n.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w == t)
    };
    if has("8K") || has("4320P") {
        500
    } else if has("4K") || has("UHD") || has("2160P") {
        400
    } else if has("QHD") || has("1440P") {
        350
    } else if has("FHD") || has("1080P") {
        300
    } else if has("HD") || has("720P") {
        200
    } else if has("SD") || has("480P") || has("576P") {
        100
    } else {
        0
    }
}

/// Resolution from actual video dimensions, including cropped widescreen masters.
fn resolution_quality(width: i64, height: i64) -> i32 {
    if width >= 7000 || height >= 4320 {
        500
    } else if width >= 3500 || height >= 2160 {
        400
    } else if width >= 2500 || height >= 1440 {
        350
    } else if width >= 1800 || height >= 1080 {
        300
    } else if width >= 1200 || height >= 720 {
        200
    } else if width > 0 || height > 0 {
        100
    } else {
        0
    }
}

/// Provider names carry tags ("EN - The Office (2005) 4K"); keep the title (the desktop's `cleanTitle`).
pub fn clean_title(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if let Some(i) = s.find(|c: char| c == '-' || c == '|' || c == ':') {
        let head = s[..i].trim();
        if (2..=3).contains(&head.len()) && head.chars().all(|c| c.is_ascii_uppercase()) {
            s = s[i + 1..].trim().to_string();
        }
    }
    let drop = [
        "4K", "UHD", "FHD", "HD", "SD", "HEVC", "H264", "H265", "H.264", "H.265", "MULTI", "VOSTFR",
    ];
    s.split_whitespace()
        .filter(|w| !drop.contains(&w.to_uppercase().as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One canonical card per title for browse: provider titles keyed by TMDB id (quality/added from the
/// best copies, optionally restricted to one playlist login), flagged `owned` when the media server
/// has the same title (by TMDB id, falling back to the title+year key home() uses); server titles
/// with no provider match appended with `playlists: false`. Pure over its inputs, so it is unit-tested.
fn merged_catalogue(
    ix: &Index,
    shows: bool,
    owned_list: &[Owned],
    playlist: Option<&str>,
) -> Vec<Value> {
    merged_catalogue_matching(ix, shows, owned_list, playlist, "", usize::MAX)
}

/// One merged-catalogue title before its card JSON exists: everything browse filtering/sorting needs,
/// with the sort/search keys normalized once instead of per comparison. `owned` indexes `owned_list`.
#[derive(Clone)]
struct CatEntry<'a> {
    info: Option<&'a Info>,
    owned: Option<usize>,
    playlists: bool,
    quality: i32,
    added: i64,
    title_lower: String,
    genres_lower: Vec<String>,
    year: i64,
    rating: f64,
}

/// The merged catalogue as entries, in card order (provider titles in catalogue order, then server-only
/// titles). Filter before constructing cards. Still consume owned matches for non-matching provider
/// titles, so searching by an alternative filename cannot introduce a duplicate title.
fn catalogue_entries<'a>(
    ix: &'a Index,
    shows: bool,
    owned_list: &'a [Owned],
    playlist: Option<&str>,
    q: &str,
    limit: usize,
) -> Vec<CatEntry<'a>> {
    let filtered: Vec<(usize, &Owned)> = owned_list
        .iter()
        .enumerate()
        .filter(|(_, o)| o.show == shows)
        .collect();
    let mut by_id = HashMap::new();
    let mut by_key = HashMap::new();
    for (i, o) in &filtered {
        if let Some(id) = o.tmdb {
            by_id.entry(id).or_insert(*i);
        }
        by_key.entry(o.own_key.as_str()).or_insert(*i);
    }
    let mut consumed = HashSet::new();
    let mut out = Vec::new();
    let order = if shows {
        &ix.show_order
    } else {
        &ix.movie_order
    };
    let infos = if shows { &ix.tv } else { &ix.movies };
    for id in order {
        let Some(info) = infos.get(id) else { continue };
        let matches = q.is_empty() || info.search_title.contains(q);
        if !matches && filtered.is_empty() {
            continue;
        }
        let eligible = |login: usize| {
            playlist.is_none_or(|uid| ix.logins.get(login).is_some_and(|l| l.uid == uid))
        };
        // The copies fold only feeds a card being built (or the playlist filter's eligibility check):
        // a non-matching search title consumes its owned match below without paying for it.
        let copies = if matches || playlist.is_some() {
            if shows {
                ix.shows
                    .get(id)
                    .into_iter()
                    .flatten()
                    .filter(|c| eligible(c.login))
                    .fold(None, |best, c| Some(max_copy(best, c.quality, c.added)))
            } else {
                ix.films
                    .get(id)
                    .into_iter()
                    .flatten()
                    .filter(|c| eligible(c.login))
                    .fold(None, |best, c| Some(max_copy(best, c.quality, c.added)))
            }
        } else {
            None
        };
        if playlist.is_some() && copies.is_none() {
            continue;
        }
        let slot = by_id
            .get(id)
            .copied()
            .or_else(|| by_key.get(info.owned_key.as_str()).copied());
        if let Some(slot) = slot {
            consumed.insert(slot);
        }
        if !matches {
            continue;
        }
        let (quality, added) = copies.unwrap_or((0, 0));
        out.push(CatEntry {
            info: Some(info),
            owned: slot,
            playlists: true,
            quality,
            added,
            title_lower: info.title.to_lowercase(),
            genres_lower: info.genres.iter().map(|g| g.to_lowercase()).collect(),
            year: info.year.unwrap_or(0),
            rating: info.rating.unwrap_or(0.0),
        });
        if out.len() >= limit {
            return out;
        }
    }
    for (i, o) in &filtered {
        if consumed.contains(i) || (!q.is_empty() && !o.title_lower.contains(q)) {
            continue;
        }
        out.push(CatEntry {
            info: None,
            owned: Some(*i),
            playlists: o.card["playlists"] == true,
            quality: 0,
            added: o.card["added"].as_i64().unwrap_or(0),
            title_lower: o.title_lower.clone(),
            genres_lower: o.card["genres"]
                .as_array()
                .map(|g| {
                    g.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_lowercase()))
                        .collect()
                })
                .unwrap_or_default(),
            year: o.card["year"].as_i64().unwrap_or(0),
            rating: o.card["rating"].as_f64().unwrap_or(0.0),
        });
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// A catalogue entry as its card JSON (the shape browse/home/search have always returned).
fn entry_card(e: &CatEntry, shows: bool, owned_list: &[Owned]) -> Value {
    match e.info {
        Some(info) => {
            let mut card = info_card(info, shows, e.quality);
            card["added"] = json!(e.added);
            card["playlists"] = json!(true);
            card["owned"] = json!(e.owned.is_some());
            card
        }
        None => {
            let mut card = owned_list[e.owned.unwrap_or(0)].card.clone();
            card["owned"] = json!(true);
            if card["playlists"].is_null() {
                card["playlists"] = json!(false);
            }
            card
        }
    }
}

fn merged_catalogue_matching(
    ix: &Index,
    shows: bool,
    owned_list: &[Owned],
    playlist: Option<&str>,
    q: &str,
    limit: usize,
) -> Vec<Value> {
    catalogue_entries(ix, shows, owned_list, playlist, q, limit)
        .iter()
        .map(|e| entry_card(e, shows, owned_list))
        .collect()
}

fn max_copy(best: Option<(i32, i64)>, quality: i32, added: i64) -> (i32, i64) {
    best.map_or((quality, added), |(q, a)| (q.max(quality), a.max(added)))
}

/// An f64 as a sortable u64 with total_cmp's ordering (NaN greatest, then positives, then negatives).
fn rating_key(r: f64) -> u64 {
    let b = r.to_bits();
    if r.is_nan() {
        u64::MAX
    } else if r >= 0.0 {
        b | (1u64 << 63)
    } else {
        !b
    }
}

/// Scope/search/genre filtering, sorting and pagination over catalogue entries. Card JSON is built
/// only for the requested page; `total` counts every entry that passed the filters, as before.
fn browse_entries(
    mut entries: Vec<CatEntry>,
    scope: &str,
    q: &str,
    genre: &str,
    sort: &str,
    offset: usize,
    limit: usize,
    shows: bool,
    owned_list: &[Owned],
) -> Value {
    match scope {
        "server" => entries.retain(|e| e.owned.is_some()),
        "playlists" => entries.retain(|e| e.playlists),
        _ => {}
    }
    let q = q.trim().to_lowercase();
    if !q.is_empty() {
        entries.retain(|e| e.title_lower.contains(&q));
    }
    if !genre.is_empty() {
        let genre = genre.to_lowercase();
        entries.retain(|e| e.genres_lower.iter().any(|g| g == &genre));
    }
    match sort {
        "recent" => entries.sort_by_cached_key(|e| -e.added),
        "year" => entries.sort_by_cached_key(|e| -e.year),
        "rating" => entries.sort_by_cached_key(|e| std::cmp::Reverse(rating_key(e.rating))),
        _ => entries.sort_by_cached_key(|e| e.title_lower.clone()),
    }
    let total = entries.len();
    let items: Vec<Value> = entries
        .iter()
        .skip(offset)
        .take(limit)
        .map(|e| entry_card(e, shows, owned_list))
        .collect();
    json!({ "items": items, "total": total })
}

fn own_key(title: &str, year: Option<i64>) -> String {
    format!(
        "{}|{}",
        title
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>(),
        year.unwrap_or(0)
    )
}

fn img(path: Option<&str>, size: &str) -> Option<String> {
    // Cinemeta's are whole addresses.
    path.filter(|p| p.starts_with('/') || p.starts_with("https://"))
        .map(|p| if p.starts_with('/') { format!("https://image.tmdb.org/t/p/{size}{p}") } else { p.to_string() })
}

/// §9.3: a no-body Home ask made before the first index publish gets the same
/// 503 immediately instead of parking a catalogue worker (and a client API
/// thread) for up to 750 ms in `wait_index`. "No-body" is exact: the caller
/// passes `body.is_some()`, and the HTTP layer only supplies a body for a
/// non-empty POST, so a body-less ask (the client's Home GET) qualifies and a
/// Home ask carrying a body does not. Only Home qualifies: the client re-asks
/// an empty, not-ready Home on its 0.5 s/3 s poll tick and on `select`, and a
/// saved Home view is already served by the cached-view shortcut before the
/// wait, so the worst case is one extra retry tick. Library, Title, Sources
/// and Search have no equivalent automatic re-ask (an empty Library answer
/// would also stick under the client's poll gates), so they keep the wait.
fn home_no_wait(parts: &[&str], has_body: bool) -> bool {
    !has_body && matches!(parts, ["home", "movies" | "shows"])
}

/// TMDB's lists that Home's shelves are made from.
fn ranking_lists(shows: bool) -> [(&'static str, &'static str); 3] {
    if shows {
        [("trending", "trending/tv/week"), ("new", "tv/on_the_air"), ("popular", "tv/popular")]
    } else {
        [("trending", "trending/movie/week"), ("new", "movie/now_playing"), ("popular", "movie/popular")]
    }
}

/// What looking at one show came to while idle.
enum IdleShow {
    Nothing,
    Worked,
    Busy,
}

impl Api {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        let own = std::fs::read(dir.join("positions.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let skips: HashMap<String, Value> = std::fs::read(dir.join("skips.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let model_segs: HashMap<(String, bool), ModelSeg> =
            std::fs::read(dir.join("model-segments.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .and_then(|v| v.as_array().cloned())
                .map(|a| {
                    a.iter()
                        .filter_map(|e| {
                            let key = e["key"].as_str()?.to_string();
                            let head = e["head"].as_bool()?;
                            Some((
                                (key, head),
                                ModelSeg {
                                    from: e["from"].as_f64()?,
                                    end: e["end"].as_f64()?,
                                    complete: e["complete"].as_bool().unwrap_or(false),
                                },
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
        let _ = std::fs::create_dir_all(dir.join("fingerprints-provider"));
        let views = crate::cache::ViewCache::new(dir.join("views"));
        Arc::new(Api {
            core: std::sync::OnceLock::new(),
            live: Default::default(),
            whats_on: whats_on::WhatsOn::new(dir.join("live")),
            live_pages: Default::default(),
            addons: addons::Addons::at(&dir),
            jellyfin: jellyfin::Jellyfin::new(dir.clone()),
            remote_media: remote_media::RemoteMedia::new(dir.join("remote-media.cache")),
            warm: warm::Warmer::default(),
            whole: AtomicBool::new(false),
            late: AtomicBool::new(false),
            begun: Mutex::new((u64::MAX, Instant::now())),
            series_loads: crate::flight::Flights::new(),
            probe_loads: crate::flight::Flights::new(),
            index: RwLock::new(None),
            asked: std::sync::atomic::AtomicI64::new(0),
            away: AtomicBool::new(false),
            filed: Mutex::new(None),
            turning: Mutex::new(()),
            turn: std::sync::Condvar::new(),
            building: AtomicBool::new(false),
            index_wait: Mutex::new(()),
            index_cv: Condvar::new(),
            dir,
            views,
            own: Mutex::new(own),
            skips: Mutex::new(skips),
            skips_busy: AtomicBool::new(false),
            skips_rest: Mutex::new(None),
            pcm_queue: Mutex::new(VecDeque::new()),
            pcm_ready: Condvar::new(),
            pcm_started: AtomicBool::new(false),
            pcm_active: Mutex::new(None),
            model_segs: Mutex::new(model_segs),
            model_partial: Mutex::new(HashMap::new()),
            rankings: Mutex::new(HashMap::new()),
            idle_dead: Mutex::new(HashMap::new()),
            series: Mutex::new(HashMap::new()),
            series_refreshes: Arc::new(Mutex::new(HashMap::new())),
            probes: Mutex::new(HashMap::new()),
            redirects: Mutex::new(HashMap::new()),
            straight: Mutex::new(HashSet::new()),
            torrents: Mutex::new(HashMap::new()),
            sizes: Mutex::new(HashMap::new()),
            owned_cache: Mutex::new(None),
            owned_build: Mutex::new(()),
            probes_rev: AtomicU64::new(0),
            owned_calls: AtomicU64::new(0),
            owned_hits: AtomicU64::new(0),
            owned_debug: std::env::var_os("JASKTV_OWNED_DEBUG").is_some(),
        })
    }

    /// Keeps the join fresh: at start, then every ten minutes (the lists change a few times a day).
    pub fn run(self: Arc<Self>, core: Arc<Core>) {
        let _ = self.core.set(Arc::downgrade(&core));
        let weak = Arc::downgrade(&core);
        core.images.ask_first(Box::new(move |path| {
            let core = weak.upgrade().filter(|c| c.link.in_app())?;
            Some(crate::logins::fetch(&core, &format!("/img/{path}"), Duration::from_secs(8))?.body)
        }));
        self.warm.start(core.clone());
        {
            let core = core.clone();
            std::thread::spawn(move || core.api.whats_on.run(&core));
        }
        {
            let core = core.clone();
            std::thread::spawn(move || {
                let mut read = None;
                loop {
                    crate::wait_for_window();
                    core.api.jellyfin.keep(&core, &mut read);
                    std::thread::sleep(Duration::from_secs(30));
                }
            });
        }
        if core.link.in_app() {
            let core = core.clone();
            std::thread::spawn(move || loop {
                crate::wait_for_window();
                core.api.remote_media.refresh(&core);
                std::thread::sleep(Duration::from_secs(3));
            });
        }
        let (mut seen, mut built, mut tidied) = (Value::Null, Instant::now(), Instant::now());
        let mut latest = (Value::Null, Instant::now());
        let started_at = Instant::now();
        // The saved catalogue first: a title tapped right after opening waits for it. Working out what to watch for
        // changes (below) reads the whole match table once, which took longer than the loading itself. The loop's
        // first turn then finds the same fingerprint and rebuilds nothing.
        if !core.link.in_app() || crate::has_window() {
            self.build_whole(&core);
        } else {
            self.away.store(true, Ordering::SeqCst);
        }
        loop {
            if !self.needed(&core) {
                self.put_away();
                // What came and went meanwhile: lists read, matches made.
                if tidied.elapsed() >= Duration::from_secs(60) {
                    tidied = Instant::now();
                    crate::give_back_memory();
                }
            } else if self.away.swap(false, Ordering::SeqCst) {
                // Asked for again.
                self.build_whole(&core);
            }
            // Nothing to build from yet, and each part that comes would be a build of its own.
            if self.settling(&core) && !self.all_here(&core) {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            // Rebuild on VOD inputs, not live guide refreshes, provider error messages or
            // matcher progress text. The periodic rebuild still picks up metadata edits
            // that leave the matched-title counts unchanged. `fetched_at` is excluded too:
            // it is the time of the last fetch attempt, so it changes on failures that keep
            // the previous copy (and on refetches byte-identical to it) without changing any
            // input the index reads. A genuine replacement changes `bytes`/`items` here and
            // the list's content stamp in the rebuild fingerprint (byte-identical refetches
            // move neither, and a same-size content swap moves the stamp), while the
            // periodic rebuild stays the safety net for changes no trigger above sees.
            let mut lists = core.provider.status();
            if let Some(lists) = lists.as_object_mut() {
                lists.retain(|key, _| {
                    key.ends_with("/get_vod_streams") || key.ends_with("/get_series")
                });
                for list in lists.values_mut() {
                    if let Some(fields) = list.as_object_mut() {
                        fields.remove("last_error");
                        fields.remove("fetched_at");
                    }
                }
            }
            let matches = core.matcher.status();
            let playlist_revision = core.link.synced(|s| {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut rows: Vec<_> = s.playlists.iter().collect();
                rows.sort_by(|a, b| a.0.cmp(b.0));
                let mut hash = DefaultHasher::new();
                for (uid, playlist) in rows {
                    uid.hash(&mut hash);
                    playlist.hash(&mut hash);
                }
                hash.finish()
            });
            let now = json!([
                lists,
                matches["films_matched"],
                matches["shows_matched"],
                playlist_revision
            ]);
            let due = now != seen || built.elapsed() >= Duration::from_secs(600) || self.settling(&core);
            // Put away, only its file has to be up to date for whoever asks next: once nothing has changed for a minute, not
            // at every few titles matched.
            if now != latest.0 {
                latest = (now.clone(), Instant::now());
            }
            let due = if self.away.load(Ordering::SeqCst) { now != seen && latest.1.elapsed() >= Duration::from_secs(60) } else { due };
            // Embedded Android runs this core in the client's process: a catalogue rebuild
            // (seconds of CPU) must not burst-starve the UI while video plays through core.
            // Defer it by leaving `seen`/`built` untouched — the next loop retries — and keep
            // serving the published index meanwhile. The first build is never deferred (there
            // is no index to serve), and `playback_wanted()` stays true through a play
            // because position saves keep noting it; it lapses ~2 minutes after playback ends.
            let playing = due
                && core.link.in_app()
                && (self.index_held().is_some() || self.away.load(Ordering::SeqCst))
                && crate::skips::playback_wanted();
            if due && !playing {
                seen = now;
                built = Instant::now();
                self.build_whole(&core);
            }
            // Idle skip fingerprinting (provider episode fetches + audio work) is
            // launch-adjacent background load: on embedded Android it waits until
            // the session has settled, instead of starting with the first rebuild.
            let embedded_android = core.link.in_app() && cfg!(target_os = "android");
            if !embedded_android || started_at.elapsed() >= Duration::from_secs(180) {
                self.idle_skips(&core);
            }
            // Until the next look, or someone asks for a catalogue that was put away, or a window opens.
            let until = Instant::now() + Duration::from_secs(10);
            while Instant::now() < until && !(self.away.load(Ordering::SeqCst) && self.needed(&core)) {
                let guard = self.turning.lock().unwrap();
                let _ = self.turn.wait_timeout(guard, Duration::from_millis(500));
            }
        }
    }

    fn rebuild(&self, core: &Core) {
        // Diagnostic stage F (temporary): the embedded core runs its skeleton threads but never
        // builds the catalogue index, so G's heap is exactly this gate's difference. Standalone
        // cores and stock `h` are unaffected.
        if core.link.in_app() && matches!(crate::stage(), 'a'..='f') {
            eprintln!(
                "api: catalogue rebuild suppressed (diagnostic stage {})",
                crate::stage()
            );
            return;
        }
        if self.building.swap(true, Ordering::SeqCst) {
            return;
        }
        let started = Instant::now();
        let logins = logins(core);
        let fingerprint = index_fingerprint(core, &logins);
        // The fingerprint covers every input `build` reads (the logins, each playlist's
        // vod/series files, the matcher database stamp — `index_fingerprint`), and it is the
        // same stamp the on-disk cache's reuse already trusts. If it matches the published
        // index, rebuilding would produce that same index: skip the load/build, the publish
        // of a fresh Arc, and the warm burst it used to trigger. This absorbs trigger inputs
        // that cannot alter the index (a playlist record edit outside the logins, the
        // periodic refresh, …); genuinely changed inputs move the fingerprint and rebuild.
        // Put away, its file is what has to be up to date.
        let filed = self.away.load(Ordering::SeqCst) && *self.filed.lock().unwrap() == Some(fingerprint);
        if filed || self.index_held().is_some_and(|ix| ix.fingerprint == fingerprint) {
            self.building.store(false, Ordering::SeqCst);
            eprintln!("api: catalogue unchanged, rebuild skipped");
            return;
        }
        let fingerprint_elapsed = started.elapsed();
        let cache = self.dir.join(INDEX_CACHE);
        let load_start = Instant::now();
        let (mut index, cached) = match load_index_cache(&cache, fingerprint, &logins) {
            Some(ix) => (ix, true),
            None => (build(core, logins, fingerprint), false),
        };
        let load_elapsed = load_start.elapsed();
        // A fresh build grows its collections from empty (capacities overshoot); compact to
        // exact size before publishing. The cached-load path pre-reserves exactly and would
        // only reallocate, so it is left alone.
        let compact_start = Instant::now();
        if !cached {
            compact_fresh_index(&mut index);
        }
        let compact_elapsed = compact_start.elapsed();
        let populated = !index.movie_order.is_empty() || !index.show_order.is_empty();
        let publish_start = Instant::now();
        let index = Arc::new(index);
        {
            let _guard = self.index_wait.lock().unwrap();
            *self.index.write().unwrap() = Some(index.clone());
            *self.filed.lock().unwrap() = Some(fingerprint);
        }
        self.index_cv.notify_all();
        if populated {
            self.warm.request();
        }
        let publish_elapsed = publish_start.elapsed();
        self.building.store(false, Ordering::SeqCst);
        let save_start = Instant::now();
        if !cached {
            if let Err(e) = save_index_cache(&cache, fingerprint, &index) {
                eprintln!("api: couldn't save its catalogue index cache: {e}");
            }
        }
        let save_elapsed = save_start.elapsed();
        // The readiness marker comes last: it is the rebuild's total, published index and
        // cache save included, with the split so a slow stage is visible at a glance. The
        // index itself was already published above, so UI waiters were never held to this.
        eprintln!("api: {} films, {} shows ready in {:.1}s{} (fingerprint {:.2}s, {} {:.2}s, compact {:.2}s, publish {:.2}s, cache-save {:.2}s)",
            index.movie_order.len(), index.show_order.len(), started.elapsed().as_secs_f32(),
            if cached { " (cache)" } else { "" }, fingerprint_elapsed.as_secs_f32(),
            if cached { "cache-load" } else { "build" }, load_elapsed.as_secs_f32(),
            compact_elapsed.as_secs_f32(), publish_elapsed.as_secs_f32(), save_elapsed.as_secs_f32());
    }

    pub fn warm_library(&self) {
        self.warm.request();
    }

    /// Whether this is an app that signed in moments ago and hasn't got everything its library is made from yet. What it
    /// would answer by itself is wrong until then: films and shows under their playlists' names, one for each copy.
    pub(crate) fn settling(&self, core: &Core) -> bool {
        if !core.link.in_app() || !core.link.has_account() {
            return false;
        }
        let epoch = core.link.sign_in_epoch();
        let mut begun = self.begun.lock().unwrap();
        if begun.0 != epoch {
            *begun = (epoch, Instant::now());
            // An app that has it all already, as at any start but the first, answers for itself.
            let had = core.shared.matched() && core.provider.vod_lists_in(None);
            self.late.store(had, Ordering::SeqCst);
            self.whole.store(had && self.all_here(core), Ordering::SeqCst);
        }
        // Not for ever: what there is then is better than nothing.
        !self.whole.load(Ordering::SeqCst) && begun.1.elapsed() < Duration::from_secs(600)
    }

    /// Whether everything the library is made from is here, and for a device that was off, new enough.
    fn all_here(&self, core: &Core) -> bool {
        let within = self.late.load(Ordering::SeqCst).then_some(Duration::from_secs(86_400));
        core.shared.matched() && core.provider.vod_lists_in(within)
    }

    /// This device's own Home or library, for one of the account's others that has none yet. None while it has none itself.
    pub(crate) fn page_here(&self, core: &Core, page: &str) -> Option<Value> {
        if self.settling(core) || (self.index_held().is_none() && !self.away.load(Ordering::SeqCst)) {
            return None;
        }
        let parts: Vec<&str> = page.split('/').collect();
        let query = HashMap::from([("compact".to_string(), "1".to_string())]);
        self.handle(core, &parts, &query, None).filter(|(code, _)| *code == 200).map(|(_, v)| lent(v))
    }

    /// Rebuilds, and notes whether everything was here to build with.
    fn build_whole(&self, core: &Core) {
        let epoch = core.link.sign_in_epoch();
        let ready = self.all_here(core);
        self.rebuild(core);
        if ready && core.link.sign_in_epoch() == epoch {
            self.settling(core);
            self.whole.store(true, Ordering::SeqCst);
        }
    }

    /// The home server's own answer while this device is settling, or with no server another device's: they have the same
    /// account, worked out already.
    fn from_server(core: &Core, parts: &[&str], query: &HashMap<String, String>) -> Option<Value> {
        if !matches!(parts, ["home", "movies" | "shows"] | ["library"] | ["watching"] | ["title", ..] | ["season", ..]) {
            return None;
        }
        let asked: Vec<String> = query.iter().map(|(k, v)| format!("{}={}", crate::search::enc(k), crate::search::enc(v))).collect();
        let got = crate::logins::fetch(core, &format!("/api/{}?{}", parts.join("/"), asked.join("&")), Duration::from_secs(6))?;
        serde_json::from_slice(&got.body).ok().map(lent)
    }

    fn from_device(core: &Core, parts: &[&str]) -> Option<Value> {
        let got = crate::home::page_of_another(core, &parts.join("/"), Duration::from_secs(4))?;
        serde_json::from_slice(&got.body).ok().map(lent)
    }

    /// The catalogue for whoever asks for it. One put away because nobody did (see [`Api::needed`]) is read again from its
    /// file first; one that was never there yet isn't waited for.
    fn index(&self) -> Option<Arc<Index>> {
        self.asked.store(crate::link::now_ms(), Ordering::SeqCst);
        self.index_back()
    }

    /// [`Api::index`], for work that needs it only while it runs (`needed` knows when that is).
    fn index_back(&self) -> Option<Arc<Index>> {
        if let Some(index) = self.index_held() {
            return Some(index);
        }
        if !self.away.load(Ordering::SeqCst) {
            return None;
        }
        self.turn.notify_all();
        let guard = self.index_wait.lock().ok()?;
        let (_guard, _) = self.index_cv.wait_timeout_while(guard, Duration::from_secs(8), |_| self.index_held().is_none()).ok()?;
        self.index_held()
    }

    /// The catalogue if it's in memory, for work nobody waits for.
    fn index_held(&self) -> Option<Arc<Index>> {
        self.index.read().unwrap().clone()
    }

    /// Whether the catalogue should be in memory: a window shows it, or someone asked for it in the last minutes. It's the
    /// most of what core holds, and a server waits for days between questions.
    fn needed(&self, core: &Core) -> bool {
        core.link.in_app() && crate::has_window() || self.skips_busy.load(Ordering::SeqCst) || crate::link::now_ms() - self.asked.load(Ordering::SeqCst) < 300_000
    }

    /// Takes the catalogue out of memory. Its file stays.
    fn put_away(&self) {
        // Said first: whoever finds it gone then knows to have it read again.
        self.away.store(true, Ordering::SeqCst);
        if self.index.write().unwrap().take().is_some() {
            crate::give_back_memory();
        }
    }

    /// Waits briefly for the background catalogue-index restore (a few hundred ms on a phone),
    /// so tapping a card on a cached home page works instead of failing with an empty index.
    fn wait_index(&self) -> Option<Arc<Index>> {
        if let Some(index) = self.index() {
            return Some(index);
        }
        let mut guard = self.index_wait.lock().unwrap();
        let deadline = Instant::now() + Duration::from_millis(750);
        loop {
            if let Some(index) = self.index_held() {
                return Some(index);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, _) = self.index_cv.wait_timeout(guard, deadline - now).ok()?;
            guard = next;
        }
    }

    /// The index for an ask that needs one: a no-body Home ask (see
    /// `home_no_wait`) reads the published index without waiting; everything
    /// else keeps `wait_index`'s brief wait for the first publish.
    fn index_for(&self, parts: &[&str], has_body: bool) -> Option<Arc<Index>> {
        if home_no_wait(parts, has_body) {
            self.index()
        } else {
            self.wait_index()
        }
    }

    fn cached_view(&self, key: &str, signed_in: bool) -> Option<Value> {
        let mut value = self.views.get(key)?;
        if key.starts_with("library") && !signed_in {
            if let Some(o) = value.as_object_mut() {
                o.remove("watching");
                o.remove("watchlist");
            }
        }
        if let Some(object) = value.as_object_mut() {
            object.insert("cached".into(), json!(true));
        }
        Some(value)
    }

    /// Keep the last good view when a low-connection refresh produces empty shelves/channels.
    fn remember_view(&self, key: &str, body: &Value) {
        let empty = |v: &Value| match key.split('?').next() {
            Some("home/movies" | "home/shows") => {
                v["featured"].as_array().is_some_and(|a| a.is_empty())
                    && v["shelves"].as_array().is_some_and(|a| a.is_empty())
            }
            Some("live") => {
                v["channels"].as_array().is_some_and(|a| a.is_empty()) && v["guide_loading"] != true
            }
            Some("library") => {
                v["watching"].as_array().is_some_and(|a| a.is_empty())
                    && v["owned"].as_array().is_some_and(|a| a.is_empty())
                    && v["watchlist"].as_array().is_some_and(|a| a.is_empty())
            }
            _ => false,
        };
        if empty(body) && self.views.get(key).is_some_and(|old| !empty(&old)) {
            return;
        }
        self.views.put(key, body);
    }

    /// Answers /api/…; None for a path it doesn't know.
    pub fn handle(
        &self,
        core: &Core,
        parts: &[&str],
        query: &HashMap<String, String>,
        body: Option<&[u8]>,
    ) -> Option<(u16, Value)> {
        let view_key = if body.is_none() {
            view_cache_key(parts, query)
        } else {
            None
        };
        // Record the current home before any cached-view shortcut can answer, so an embedded
        // warm pass plans for the home actually on screen (see warm.rs `note_home`).
        if let ["home", kind @ ("movies" | "shows")] = parts {
            self.warm.note_home(*kind == "shows");
        }
        if let Some(key) = view_key.as_deref() {
            // On the first ask for a page in this process, its saved last view paints immediately;
            // the next ask (the client's background refresh) gets the live answer.
            if self.views.first_request(key) {
                if let Some(v) = self.cached_view(key, core.link.has_account()) {
                    return Some((200, v));
                }
            }
        }
        // Your other devices and their remote (lanpeer.rs): answered before the catalogue is ready.
        match parts {
            ["jellyfin", "discover"] => return Some(jellyfin::discover()),
            ["jellyfin"] => return Some((200, self.jellyfin.status(core))),
            ["addons"] => return Some((200, self.addons.status(core))),
            ["addons", "opened"] => return Some((200, self.addons.opened(query.get("k").map_or("", String::as_str)))),
            ["addons", action] if body.is_some() => return Some(self.addons.action(core, action, body)),
            ["jellyfin", action] if body.is_some() => {
                return Some(self.jellyfin.action(core, action, body))
            }
            ["card-art", kind @ ("movie" | "show"), id] => {
                return Some(match id.parse::<i64>() {
                    Ok(id) if id > 0 => (200, card_artwork(core, *kind == "show", id)),
                    _ => (400, json!({ "error": "bad id" })),
                })
            }
            ["scores", kind @ ("movie" | "show"), id] => {
                return Some(match id.parse::<i64>() {
                    Ok(id) if id > 0 => (200, card_scores(core, *kind == "show", id)),
                    _ => (400, json!({ "error": "bad id" })),
                })
            }
            // The library's folders, matches and downloads, here or on the home server (manage.rs).
            ["manage", rest @ ..] => return Some((200, manage::answer(core, rest, query, body))),
            ["servers"] => {
                let status = servers::status(core);
                return Some((200, status));
            }
            ["discovered"] => {
                let servers: Vec<Value> = core
                    .lan
                    .discovered()
                    .iter()
                    .map(|(name, url)| json!({ "name": name, "url": url }))
                    .collect();
                return Some((200, Value::Array(servers)));
            }
            // The media-server catalogue does not depend on the IPTV index. Let clients browse
            // cached or newly fetched owned media immediately, even while playlists are joining.
            ["owned"] => {
                return Some((
                    200,
                    Value::Array(
                        owned_snapshot(core)
                            .iter()
                            .map(|o| o.card.clone())
                            .collect(),
                    ),
                ))
            }
            ["owned-title"] => {
                let key = query.get("key").map(String::as_str).unwrap_or("");
                let snapshot = owned_snapshot(core);
                let Some(o) = snapshot
                    .iter()
                    .find(|o| o.card["key"].as_str() == Some(key))
                else {
                    return Some((404, json!({"error":"Title not found."})));
                };
                let positions = self.positions(core);
                let files: Vec<Value> = o
                    .files
                    .iter()
                    .cloned()
                    .map(|mut f| {
                        f["position"] = positions
                            .get(f["mediaKey"].as_str().unwrap_or(""))
                            .cloned()
                            .unwrap_or(Value::Null);
                        f
                    })
                    .collect();
                let mut out = serde_json::Map::with_capacity(2);
                out.insert("card".into(), o.card.clone());
                out.insert("own".into(), Value::Array(files));
                return Some((200, Value::Object(out)));
            }
            ["live"] => {
                let v = self.live.window(core, query);
                if let Some(key) = view_key.as_deref() {
                    self.remember_view(key, &v);
                }
                return Some((200, v));
            }
            // The followed sports' events and where they are on (whats_on.rs).
            ["live", "on"] => {
                let own = self.whats_on.get(core);
                let none = own["loading"] == true && own["listings"].as_array().is_none_or(Vec::is_empty);
                // An app that has never made one shows the home server's until it has: this week's games, and the same
                // account's ways to watch them.
                if let Some(mut v) = none.then(|| at_the_server(core, "on")).flatten().filter(|v| v["listings"].as_array().is_some_and(|l| !l.is_empty())) {
                    v["loading"] = json!(true);
                    v["chosen"] = own["chosen"].clone();
                    v["sports"] = own["sports"].clone();
                    return Some((200, v));
                }
                return Some((200, own));
            }
            ["live", "favourite"] => return Some(live::favourite(core, body)),
            // What Live TV's other pages show (live_pages.rs).
            ["live", what @ ("teams" | "table")] => {
                let found = self.whats_on.page(what, query.get("sport"));
                return Some(found.map_or_else(|| (404, json!({ "error": "none for that sport" })), |v| (200, v)));
            }
            // Whether a stream's account has nothing else open: a preview mustn't cut off someone watching.
            ["live", "idle"] => {
                let idle = query.get("k").and_then(|k| k.split('|').next()).is_some_and(|uid| core.provider.idle_uid(uid));
                return Some((200, json!({ "idle": idle })));
            }
            ["live", "game"] => {
                let found = self.whats_on.game(query.get("id"));
                return Some(found.map_or_else(|| (404, json!({ "error": "nothing more on that game" })), |v| (200, v)));
            }
            ["live", "month"] => {
                // The home server has it at hand; without one it's made here.
                let sports = query.get("sports").cloned().unwrap_or_else(|| self.whats_on.sports(core));
                if let Some(v) = query.get("month").and_then(|m| at_the_server(core, &format!("month?month={}&sports={}", crate::search::enc(m), crate::search::enc(&sports)))) {
                    return Some((200, v));
                }
                let found = self.whats_on.month(&sports, query.get("month"));
                return Some(found.map_or_else(|| (400, json!({ "error": "month: 2027-01" })), |v| (200, v)));
            }
            ["live", "season"] => {
                let of = |k: &str| crate::search::enc(query.get(k).map_or("", String::as_str));
                if let Some(v) = at_the_server(core, &format!("season?sport={}&back={}", of("sport"), of("back"))) {
                    return Some((200, v));
                }
                let found = self.whats_on.season(query.get("sport"), query.get("back"));
                return Some(found.map_or_else(|| (404, json!({ "error": "no season for that sport" })), |v| (200, v)));
            }
            ["live", "round"] => {
                let of = |k: &str| crate::search::enc(query.get(k).map_or("", String::as_str));
                if let Some(v) = at_the_server(core, &format!("round?sport={}&back={}&n={}", of("sport"), of("back"), of("n"))) {
                    return Some((200, v));
                }
                let found = self.whats_on.round(query.get("sport"), query.get("back"), query.get("n"));
                return Some(found.map_or_else(|| (404, json!({ "error": "no such round" })), |v| (200, v)));
            }
            ["live", "tv"] => return Some((200, live_pages::tv(core))),
            ["live", "channels"] => return Some((200, live_pages::channels(core, query.get("region")))),
            ["live", "channel"] => {
                let found = live_pages::channel(core, query.get("key"), query.get("stream"));
                return Some(found.map_or_else(|| (404, json!({ "error": "no such channel" })), |v| (200, v)));
            }
            ["live", "now"] => return Some((200, live_pages::now_page(core))),
            ["live", "streams"] => return Some((200, live_pages::streams(core, query.get("k")))),
            ["live", "seen"] => return Some(live_pages::saw(core, body)),
            ["live", "categories"] => return Some((200, live_pages::categories(core))),
            ["live", "mytv"] => return Some(live_pages::set_mytv(core, body)),
            // Playlists and the API keys: entered in a client's settings, signed in or not (local records
            // while signed out — see Link::flush_pending). Answered before the catalogue index exists.
            ["playlists"] => return Some((200, playlist_rows(core))),
            ["playlists", "add"] => return Some(add_playlist(core, body)),
            ["playlists", uid, "enabled"] => return Some(set_playlist_enabled(core, uid, body)),
            ["playlists", uid, "remove"] => return Some(remove_playlist(core, uid)),
            // A client that just paired with a standalone server hands this embedded core the mesh
            // key it received, so the LAN mesh works signed-out (see Link::mesh_identity).
            ["pair-mesh"] => {
                return Some(
                    match body
                        .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                        .and_then(|v| v["key"].as_str().map(str::to_string))
                    {
                        Some(k) => {
                            core.link.set_paired_mesh(&k);
                            (200, json!({ "ok": true }))
                        }
                        None => (400, json!({ "error": "expected {key}" })),
                    },
                )
            }
            ["settings"] => {
                return Some(if body.is_some() {
                    set_settings(core, body)
                } else {
                    (200, settings_view(core))
                })
            }
            // Fingerprints a client made from audio it already decoded for playback: core compares
            // them with neighbouring episodes and shares the ranges back (and to the account).
            ["skips"] => {
                return Some((
                    200,
                    self.live_ranges(core, query.get("k").map(String::as_str).unwrap_or("")),
                ))
            }
            ["skips", "prints"] => return Some(self.ingest_prints(core, body)),
            // Resolve the receiving device's own copy before releasing a single-stream provider.
            ["devices", "resolve"] if core.link.in_app() => {
                let item = body.and_then(|b| serde_json::from_slice::<crate::CastItem>(b).ok());
                let key = item.and_then(|item| item.media_key());
                let ready = key.as_ref().is_some_and(|key| {
                    if let Some((uid, _)) =
                        key.strip_prefix("live|").and_then(|s| s.split_once('|'))
                    {
                        return core.link.synced(|s| {
                            s.playlists
                                .get(uid)
                                .is_some_and(|p| p["enabled"] != false && p["kind"] == "XTREAM")
                        });
                    }
                    self.index()
                        .and_then(|ix| self.source(core, &ix, &key))
                        .is_some()
                });
                // A receiving client with parental controls needs the actual local channel category
                // before it releases the sender's stream. Return it only when requested.
                let category = if ready && query.contains_key("category") {
                    key.as_deref()
                        .and_then(|key| key.strip_prefix("live|"))
                        .and_then(|key| {
                            let guide = self.live.window(core, query);
                            guide["channels"]
                                .as_array()?
                                .iter()
                                .find(|channel| channel["key"].as_str() == Some(key))?["category"]
                                .as_str()
                                .map(str::to_owned)
                        })
                } else {
                    None
                };
                return Some((200, json!({"ready":ready,"category":category})));
            }
            // What is going on in the background, and whether this device is still getting its library (jobs.rs).
            ["syncing"] => return Some((200, json!({"jobs": crate::jobs::list(Duration::from_millis(1200)), "settling": self.settling(core), "late": self.late.load(Ordering::SeqCst), "bare": bare(core)}))),
            ["devices"] => {
                // This device's own TV receivers, then the account's devices.
                let mut rows = core.lan.devices();
                if let Some(all) = rows.as_array_mut() {
                    all.extend(core.tv.rows());
                }
                return Some((200, rows));
            }
            // Who is using each playlist, over every device of the account (logins.rs).
            ["logins"] => return Some((200, crate::logins::view(core))),
            ["logins", "use"] => return Some(crate::logins::used(core, body)),
            ["logins", "ask"] => return Some((200, crate::logins::asked(core, query.get("k").map(String::as_str).unwrap_or("")))),
            ["logins", "stop"] => return Some(crate::logins::stop(core, body)),
            ["logins", "claim"] => return Some(crate::logins::claimed(core, body)),
            ["devices", id, "command"] => {
                return Some(
                    match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                        Some(c) if c["type"].is_string() => {
                            if let Some(answer) = core.tv.command(id, &c) {
                                answer
                            } else if core.lan.command(id, c) {
                                (200, json!({ "sent": true }))
                            } else {
                                (
                                    409,
                                    json!({ "error": "that device isn't on this network right now" }),
                                )
                            }
                        }
                        _ => (400, json!({ "error": "expected a command with a type" })),
                    },
                )
            }
            _ => {}
        }
        if self.index().is_none() {
            if let Some(key) = view_key.as_deref() {
                if let Some(v) = self.cached_view(key, core.link.has_account()) {
                    return Some((200, v));
                }
            }
        }
        if body.is_none() && self.settling(core) {
            if let Some(v) = Self::from_server(core, parts, query).or_else(|| Self::from_device(core, parts)) {
                return Some((200, v));
            }
        }
        // A no-body Home ask does not wait for the first publish — see `home_no_wait`.
        let Some(ix) = self.index_for(parts, body.is_some()) else {
            return Some((
                503,
                json!({ "error": "the server is still reading your playlists" }),
            ));
        };
        let policy = SourcePolicy::from_query(query);
        let mut response = match parts {
            ["home", kind @ ("movies" | "shows")] => (
                200,
                self.home(
                    core,
                    &ix,
                    *kind == "shows",
                    true,
                    query.get("compact").map(String::as_str) != Some("1"),
                ),
            ),
            ["browse"] => (200, self.browse(core, &ix, query)),
            ["library"] | ["watching"] => {
                let activity = self.activity(core, &ix, policy);
                let watching = self.visible_watching(core, &activity);
                self.warm.observe(&watching, true);
                if parts[0] == "watching" {
                    (200, Value::Array(watching))
                } else {
                    let cards = owned_snapshot(core)
                        .iter()
                        .map(|o| o.card.clone())
                        .collect::<Vec<_>>();
                    self.warm.observe(&cards, false);
                    let watchlist = self.watchlist(core, &ix, &activity);
                    // Move the arrays into the response: json!() would deep-clone every card again.
                    let mut out = serde_json::Map::with_capacity(3);
                    out.insert("watching".into(), Value::Array(watching));
                    out.insert("owned".into(), Value::Array(cards));
                    out.insert("watchlist".into(), Value::Array(watchlist));
                    (200, Value::Object(out))
                }
            }
            ["search"] => (
                200,
                search(core, &ix, query.get("q").map(String::as_str).unwrap_or("")),
            ),
            ["title", kind @ ("movie" | "show"), id] => match id.parse::<i64>() {
                Ok(id) => (200, self.title(core, &ix, *kind == "show", id, policy)),
                Err(_) => (400, json!({ "error": "bad id" })),
            },
            ["season", id, n] => (200, season(core, id, n)),
            ["scores", imdb] => (200, scores(core, imdb)),
            ["probe"] => match query.get("k").and_then(|k| self.probe(core, &ix, k, Ask::of(query, Duration::from_secs(4)), None)) {
                Some(v) => (200, v),
                None => (404, json!({ "error": "can't open that" })),
            },
            ["sources", kind @ ("movie" | "show"), id] => match id.parse::<i64>() {
                Ok(id) => {
                    let n = |k: &str| query.get(k).and_then(|v| v.parse::<i64>().ok());
                    let at = n("s").zip(n("e"));
                    (
                        200,
                        self.sources(
                            core,
                            &ix,
                            *kind == "show",
                            id,
                            at,
                            query.get("torrents").is_some_and(|t| t == "1"),
                            query.get("addons").is_some_and(|t| t == "1"),
                            policy,
                        ),
                    )
                }
                Err(_) => (400, json!({ "error": "bad id" })),
            },
            ["show-sources", id] => match id.parse::<i64>() {
                Ok(id) if id > 0 => (200, self.show_sources(core, &ix, id)),
                _ => (400, json!({ "error": "bad id" })),
            },
            ["show-season-sources", id, season] => match (id.parse::<i64>(), season.parse::<i64>())
            {
                (Ok(id), Ok(season)) if id > 0 => (
                    200,
                    self.show_season_sources(
                        core,
                        &ix,
                        id,
                        season,
                        query.get("source").map(String::as_str),
                        query.get("sizes").is_some_and(|v| v == "1"),
                    ),
                ),
                (Ok(_), Err(_)) => (400, json!({ "error": "bad season" })),
                _ => (400, json!({ "error": "bad id" })),
            },
            ["save"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.save(core, &ix, &v) {
                    Ok(id) => (200, json!({ "ok": true, "id": id })),
                    Err(e) => (400, json!({ "error": e })),
                },
                None => (
                    400,
                    json!({ "error": "expected {key, tmdb, show, season, episode}" }),
                ),
            },
            ["save-batch"] => match body
                .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                .and_then(|v| v["items"].as_array().cloned())
            {
                Some(items) => (200, self.save_batch(core, &ix, &items)),
                None => (400, json!({ "error": "expected {items:[...]}" })),
            },
            ["saves"] => match &core.library {
                Some(l) => (200, l.list()),
                None => (404, json!({ "error": "this server has no library" })),
            },
            ["saves", id, "remove"] => match &core.library {
                Some(l) if l.remove(id) => (200, json!({ "ok": true })),
                _ => (404, json!({ "error": "not found" })),
            },
            ["saves", id, "retry"] => match &core.library {
                Some(l) if l.retry(id) => (200, json!({ "ok": true })),
                _ => (404, json!({ "error": "not found" })),
            },
            ["watchlist"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.set_watchlist(core, &ix, &v) {
                    Ok(()) => (
                        200,
                        json!({"watchlist": self.watchlist(core, &ix, &self.activity(core, &ix, policy))}),
                    ),
                    Err(e) => (400, json!({"error": e})),
                },
                None => (400, json!({"error": "expected {tmdb, show, saved}"})),
            },
            ["sourcepref"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.set_source_pref(core, &v) {
                    Ok(()) => (200, json!({"ok": true})),
                    Err(e) => (400, json!({"error": e})),
                },
                None => (
                    400,
                    json!({"error": "expected {key, tmdb, show, season, episode, saved}"}),
                ),
            },
            ["watching", "remove"] => {
                match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                    Some(v) => match self.dismiss_watching(core, &ix, &v) {
                        Ok(()) => (200, json!({"watching": self.watching(core, &ix)})),
                        Err(e) => (400, json!({"error": e})),
                    },
                    None => (
                        400,
                        json!({"error": "expected a title identity and activity timestamp"}),
                    ),
                }
            }
            ["position"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.save_position(core, &ix, &v) {
                    Ok(()) => (200, json!({ "ok": true })),
                    Err(e) => (400, json!({ "error": e })),
                },
                None => (400, json!({ "error": "expected {key, p, d}" })),
            },
            _ => return None,
        };
        if let Some(key) = view_key {
            if response.0 == 200 && self.settling(core) && !self.late.load(Ordering::SeqCst) {
                // Not much of an answer yet, and neither the app nor the next start should take it for one.
                if matches!(parts, ["home", _] | ["library"]) {
                    response.1["cached"] = json!(true);
                }
            } else if response.0 == 200 {
                self.remember_view(&key, &response.1);
            }
        }
        Some(response)
    }

    // ---- playback -----------------------------------------------------------------------------------------------

    pub fn jellyfin_image(&self, core: &Core, request: tiny_http::Request, id: &str, kind: &str) {
        self.jellyfin.image(core, request, id, kind);
    }

    /// Where a media key's file is: a provider URL with the playlist's user agent, or a file on this PC.
    fn source(&self, core: &Core, ix: &Index, key: &str) -> Option<(String, Option<String>)> {
        if let Some(id) = key.strip_prefix("own:") {
            if id.starts_with("jf-") && self.jellyfin.contains(core, id) {
                return Some((
                    format!(
                        "{}/api/direct?k={}",
                        core.link.local_url(),
                        crate::search::enc(key)
                    ),
                    None,
                ));
            }
            if let Some(path) = core.media.as_ref().and_then(|media| media.file(id)) {
                return Some((path.to_string_lossy().into_owned(), None));
            }
            if core.link.in_app() && self.remote_media.contains(core, id) {
                return Some((
                    format!(
                        "{}/api/direct?k={}",
                        core.link.local_url(),
                        crate::search::enc(key)
                    ),
                    None,
                ));
            }
            return None;
        }
        if key.starts_with("tor:") {
            return self.torrent_url(core, key, "127.0.0.1").map(|u| (u, None));
        }
        if key.starts_with("past|") {
            return live_pages::past(core, key);
        }
        if key.starts_with("add|") {
            let (url, headers) = self.addons.link(core, key)?;
            // One that needs headers is read through core, which adds them.
            let own = || format!("{}/api/direct?k={}", core.link.local_url(), crate::search::enc(key));
            return Some((if headers.is_empty() { url } else { own() }, None));
        }
        let mut parts = key.splitn(3, '|');
        let (kind, uid, rest) = (parts.next()?, parts.next()?, parts.next()?);
        let li = ix.logins.iter().position(|l| l.uid == uid)?;
        let l = &ix.logins[li];
        let agent = (!l.agent.is_empty()).then(|| l.agent.clone());
        match kind {
            "movie" => {
                let tmdb = ix.by_stream.get(&(li, rest.to_string()))?;
                let copy = ix
                    .films
                    .get(tmdb)?
                    .iter()
                    .find(|c| c.login == li && c.stream == rest)?;
                Some((
                    format!(
                        "{}/movie/{}/{}/{}.{}",
                        l.url, l.user, l.pass, copy.stream, copy.ext
                    ),
                    agent,
                ))
            }
            "ep" => {
                let (series, id) = rest.split_once('/')?;
                let info = self.series_info(core, ix, li, series, false)?;
                let lists: Vec<&Value> = match &info["episodes"] {
                    Value::Object(m) => m.values().collect(),
                    Value::Array(a) => a.iter().collect(),
                    _ => vec![],
                };
                let e = lists
                    .into_iter()
                    .filter_map(Value::as_array)
                    .flatten()
                    .find(|e| text(&e["id"]) == id)?;
                let ext = Some(text(&e["container_extension"]))
                    .filter(|x| !x.is_empty())
                    .unwrap_or_else(|| "mkv".into());
                Some((
                    format!("{}/series/{}/{}/{id}.{ext}", l.url, l.user, l.pass),
                    agent,
                ))
            }
            _ => None,
        }
    }

    /// Idle detection work: while nothing is playing, fingerprint head/tail audio for episodes of
    /// shows in Continue Watching / the Watchlist so ranges are ready before anyone presses play.
    /// One episode at a time, only when the provider reports no stream open (its one connection is
    /// never contended), and prints are cached so each episode costs this once.
    fn idle_skips(self: &Arc<Self>, core: &Arc<Core>) {
        if crate::skips::idle_rests() {
            return;
        }
        // Looking costs too: it reads the saved prints of every episode of six shows and asks the provider whether
        // it is busy. So after a pass with nothing to do it rests, until something was played or a while went by.
        let played = crate::skips::last_play_ms();
        let resting = |&(until, seen): &(Instant, u64)| seen == played && Instant::now() < until;
        if self.skips_rest.lock().unwrap().as_ref().is_some_and(resting) {
            return;
        }
        if self.skips_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (api, core) = (self.clone(), core.clone());
        std::thread::spawn(move || {
            // Every pass needs the catalogue: seldom, where it's put away between questions.
            let shown = core.link.in_app() && crate::has_window();
            let mut rest = Some(Duration::from_secs(if shown { 600 } else { 3600 }));
            // The home server reads for every device, or with none the keeper (home.rs): an app only where it is that.
            let served = core.link.in_app() && (crate::logins::served(&core) || crate::home::another_reads(&core));
            if served {
                rest = Some(Duration::from_secs(60));
            }
            for show_id in if served { Vec::new() } else { api.idle_targets(&core) } {
                match api.idle_show(&core, show_id) {
                    IdleShow::Nothing => continue,
                    IdleShow::Worked => rest = None,
                    IdleShow::Busy => {
                        static STRANGERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                        let strangers = crate::logins::strangers(&core);
                        rest = Some(crate::logins::rest_for(strangers, STRANGERS.swap(strangers, Ordering::SeqCst)));
                        break;
                    }
                }
                // Pace the pass: fetching + classifying is real CPU/network work in this process;
                // without gaps it starves the UI whenever nothing is playing.
                std::thread::sleep(Duration::from_secs(10));
            }
            *api.skips_rest.lock().unwrap() = rest.map(|d| (Instant::now() + d, played));
            api.skips_busy.store(false, Ordering::SeqCst);
        });
    }

    fn idle_targets(&self, core: &Core) -> Vec<i64> {
        let Some(ix) = self.index_back() else {
            return Vec::new();
        };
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
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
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
    /// Busy: the provider has a stream open — the pass stops and retries on a later trigger.
    fn idle_show(self: &Arc<Self>, core: &Core, tmdb_id: i64) -> IdleShow {
        let Some(ix) = self.index_back() else { return IdleShow::Nothing };
        let Some(c) = Self::preferred_show(&ix, tmdb_id, SourcePolicy::default()) else {
            return IdleShow::Nothing;
        };
        let login = &ix.logins[c.login];
        let source = crate::provider::source_key("XTREAM", &login.url, &login.user);
        if !core.provider.idle_ok(&source) {
            return IdleShow::Busy;
        }
        let episodes = self.provider_episodes(core, &ix, c.login, &c.series, &self.positions(core));
        let cache = self.dir.join("fingerprints-provider");
        // Partial prints (a tap that only caught the tail, say) are not done: both ends are needed.
        let needs_prints = |e: &Value| {
            e["mediaKey"].as_str().is_some_and(|k| {
                match crate::skips::read_prints(&cache, &print_id(k)) {
                    Some(p) => {
                        let d = if p.duration > 0.0 {
                            p.duration
                        } else {
                            e["probe"]["duration"].as_f64().unwrap_or(0.0)
                        };
                        !(head_prints_complete(&p, d) && tail_prints_complete(&p, d))
                    }
                    None => true,
                }
            })
        };
        // One that wouldn't open is left alone for a while: the first gap is always taken first, so it held up every
        // episode after it.
        let dead: HashSet<String> = {
            let mut dead = self.idle_dead.lock().unwrap();
            dead.retain(|_, at| at.elapsed() < Duration::from_secs(6 * 3600));
            dead.keys().cloned().collect()
        };
        let needs = |e: &Value| {
            !e["mediaKey"].as_str().is_some_and(|k| dead.contains(k))
                && (needs_prints(e)
                    || e["mediaKey"].as_str().is_some_and(|k| {
                        let (h, t) = self.model_needed(&core.link, k);
                        h || t
                    }))
        };
        // Window around the latest meaningful position first (the episode being watched and its
        // neighbours — the next episode's detection depends on these), then the earliest gap.
        let latest = episodes
            .iter()
            .enumerate()
            .filter(|(_, e)| meaningful(&e["position"]))
            .max_by_key(|(_, e)| e["position"]["t"].as_i64().unwrap_or(0))
            .map(|(i, _)| i);
        let horizon = latest.map(|i| i.saturating_sub(2)).unwrap_or(0);
        let Some(i) = (horizon..episodes.len())
            .find(|&j| needs(&episodes[j]))
            .or_else(|| episodes.iter().position(|e| needs(e)))
        else {
            return IdleShow::Nothing;
        };
        let mut fingerprinted = false;
        for j in i.saturating_sub(2)..(i + 3).min(episodes.len()) {
            if needs(&episodes[j]) {
                if !core.provider.idle_ok(&source) {
                    return IdleShow::Busy;
                }
                match self.idle_episode(core, &ix, &episodes[j], &source) {
                    None => return IdleShow::Busy,
                    Some(worked) => fingerprinted |= worked,
                }
                // Pace: each episode is several provider fetches plus in-process classification.
                std::thread::sleep(Duration::from_secs(4));
            }
        }
        if fingerprinted {
            if let Some(key) = episodes[i]["mediaKey"].as_str() {
                self.detect_skips(core, &ix, key);
            }
            if let Some(l) = latest {
                if l != i {
                    if let Some(key) = episodes[l]["mediaKey"].as_str() {
                        self.detect_skips(core, &ix, key);
                    }
                }
            }
        }
        if fingerprinted { IdleShow::Worked } else { IdleShow::Nothing }
    }

    /// The widest PCM segment classified for a key/field so far, if any.
    fn model_seg(&self, key: &str, head: bool) -> Option<ModelSeg> {
        self.model_segs
            .lock()
            .unwrap()
            .get(&(key.to_string(), head))
            .cloned()
    }

    /// Records a classified segment's coverage (the widest single segment wins; a complete
    /// segment is never replaced by an incomplete one). Persisted locally beside skips.json so
    /// restarts keep the distinction between complete classifications and partial ones.
    fn record_model_seg(&self, key: &str, head: bool, from: f64, end: f64, complete: bool) {
        let mut map = self.model_segs.lock().unwrap();
        let changed = match map.get_mut(&(key.to_string(), head)) {
            None => {
                map.insert(
                    (key.to_string(), head),
                    ModelSeg {
                        from,
                        end,
                        complete,
                    },
                );
                true
            }
            Some(old) => {
                if old.complete && !complete {
                    false
                } else if complete && !old.complete {
                    *old = ModelSeg {
                        from,
                        end,
                        complete,
                    };
                    true
                } else if end - from > old.end - old.from + 1.0 {
                    *old = ModelSeg {
                        from,
                        end,
                        complete,
                    };
                    true
                } else {
                    false
                }
            }
        };
        if !changed {
            return;
        }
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
            let covered = |field: &str, srcf: &str| {
                range_of(&c[field]).is_some()
                    && c.get(srcf)
                        .and_then(Value::as_str)
                        .or_else(|| c.get("src").and_then(Value::as_str))
                        != Some("model")
            };
            if covered("intro", "introSrc") {
                needed.0 = false;
            }
            if covered("credits", "creditsSrc") {
                needed.1 = false;
            }
        }
        if self.model_seg(key, true).map_or(false, |s| s.complete) {
            needed.0 = false;
        }
        if self.model_seg(key, false).map_or(false, |s| s.complete) {
            needed.1 = false;
        }
        let queue = self.pcm_queue.lock().unwrap();
        let active = self.pcm_active.lock().unwrap();
        for head in [true, false] {
            let pending = queue.iter().any(|j| j.key == key && j.head == head)
                || active.as_ref().is_some_and(|(k, h)| k == key && *h == head);
            if pending || queue.len() >= 4 {
                if head {
                    needed.0 = false;
                } else {
                    needed.1 = false;
                }
            }
        }
        needed
    }

    /// Rebuilds a modelled field's reference frames from the prints now stored, when they cover
    /// the range more fully than the frames captured when the proposal was made (prints read at
    /// proposal time may since have grown; the range itself is unchanged and fingerprint ranges
    /// are never touched — detection supplies their frames).
    fn refresh_model_refs(&self, link: &Arc<crate::link::Link>, key: &str, head: bool) {
        let Some(cur) = self.raw_ranges(link, key) else {
            return;
        };
        let (field, pfield, srcf) = if head {
            ("intro", "introPrints", "introSrc")
        } else {
            ("credits", "creditsPrints", "creditsSrc")
        };
        let Some(range) = range_of(&cur[field]) else {
            return;
        };
        if cur
            .get(srcf)
            .and_then(Value::as_str)
            .or_else(|| cur.get("src").and_then(Value::as_str))
            != Some("model")
        {
            return;
        }
        let cur_len = cur
            .get(pfield)
            .and_then(Value::as_array)
            .map_or(0, |a| a.len());
        let Some(prints) =
            crate::skips::read_prints(&self.dir.join("fingerprints-provider"), &print_id(key))
        else {
            return;
        };
        let refs = if head {
            range_refs(Some(range), 0.0, &prints.head, 1406)
        } else {
            range_refs(Some(range), prints.tail_from, &prints.tail, 1875)
        };
        if refs.len() <= cur_len {
            return;
        }
        let refs_of = |f: &str| {
            cur.get(f)
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |a| {
                    a.iter()
                        .filter_map(|n| n.as_u64().and_then(|u| u32::try_from(u).ok()))
                        .collect()
                })
        };
        let (intro_refs, credits_refs) = if head {
            (refs, refs_of("creditsPrints"))
        } else {
            (refs_of("introPrints"), refs)
        };
        self.store_skips(
            link,
            key,
            range_of(&cur["intro"]),
            range_of(&cur["credits"]),
            intro_refs,
            credits_refs,
            cur.get("introSrc")
                .and_then(Value::as_str)
                .or_else(|| cur.get("src").and_then(Value::as_str)),
            cur.get("creditsSrc")
                .and_then(Value::as_str)
                .or_else(|| cur.get("src").and_then(Value::as_str)),
        );
    }

    /// One idle episode: fetches each segment still missing prints and/or a completed model
    /// classification (head and tail independently), merging prints as each segment lands so an
    /// interruption keeps finished work. Model PCM is queued to the single classifier worker
    /// (never classified synchronously here, where it would compete with playback). Returns
    /// None when the provider went busy mid-episode (pass stops), else whether prints arrived.
    fn idle_episode(
        self: &Arc<Self>,
        core: &Core,
        ix: &Index,
        ep: &Value,
        source: &str,
    ) -> Option<bool> {
        let Some(key) = ep["mediaKey"].as_str() else {
            return Some(false);
        };
        let dead = || {
            self.idle_dead.lock().unwrap().insert(key.to_string(), Instant::now());
            Some(false)
        };
        let Some((input, agent)) = self.source(core, ix, key) else {
            return dead();
        };
        let Some(probe) = self.probe(core, ix, key, Ask::Idle, None) else {
            return if crate::skips::idle_rests() { None } else { dead() };
        };
        let duration = probe["duration"].as_f64().unwrap_or(0.0);
        if duration <= 0.0 {
            return dead();
        }
        let cache = self.dir.join("fingerprints-provider");
        let prints_now = crate::skips::read_prints(&cache, &print_id(key));
        let (head_p, tail_p) = match &prints_now {
            Some(p) => (
                !head_prints_complete(p, duration),
                !tail_prints_complete(p, duration),
            ),
            None => (true, true),
        };
        let (head_m, tail_m) = self.model_needed(&core.link, key);
        let ua = agent.as_deref().unwrap_or("").to_string();
        let mut worked = false;
        // Re-checked between segments: playback may have started during a fetch (the fetch
        // itself also aborts on note_playback). Unfinished segments are retried next pass.
        if head_p || head_m {
            worked |= self.idle_segment(
                core,
                source,
                &input,
                &ua,
                key,
                duration,
                0.0,
                expected_head_len(duration),
                true,
                head_p,
                head_m,
                prints_now.as_ref(),
            )?;
        }
        if tail_p || tail_m {
            worked |= self.idle_segment(
                core,
                source,
                &input,
                &ua,
                key,
                duration,
                duration - expected_tail_len(duration),
                expected_tail_len(duration),
                false,
                tail_p,
                tail_m,
                prints_now.as_ref(),
            )?;
        }
        Some(worked)
    }

    /// One turn of reading a head or tail segment of the idle pass: a login is held for a minute and a half at most
    /// (skips::Part), so a long segment takes several, minutes apart. Once it is all here, its prints are merged into
    /// stored coverage, never blindly overwritten, and its sound goes to the classifier. None: the login is in use,
    /// something plays, or there is more to read another time.
    fn idle_segment(
        self: &Arc<Self>,
        core: &Core,
        source: &str,
        input: &str,
        ua: &str,
        key: &str,
        duration: f64,
        from: f64,
        len: f64,
        head: bool,
        need_prints: bool,
        need_model: bool,
        existing: Option<&crate::skips::Prints>,
    ) -> Option<bool> {
        let pid = print_id(key);
        let part = crate::skips::Part::new(&self.dir.join("reading"), &pid, from, len);
        if !part.whole() {
            // Playing kills what it runs, here or on another device.
            let lease = background(core, source, Kind::Idle, Duration::ZERO)?;
            let started = Instant::now();
            let turn = part.read(std::path::Path::new(input), ua, &lease.stop);
            eprintln!("api: background read of {key}: {} s, {} of {} s of sound{}", started.elapsed().as_secs(), part.done().round(), len.round(),
                if lease.ok() { "" } else { "; left for a device in use" });
            match turn {
                crate::skips::Turn::Whole => {}
                // It doesn't open or has no sound: on to the next one.
                crate::skips::Turn::Nothing if lease.ok() => return Some(false),
                _ => return None,
            }
        }
        let Some((prints, samples)) = part.take() else { return Some(false) };
        if need_prints {
            let (head_prints, tail_from, tail) = if head {
                let tail_from = existing.map_or(duration - expected_tail_len(duration), |p| p.tail_from);
                (prints, tail_from, Vec::new())
            } else {
                (Vec::new(), from, prints)
            };
            let inc = crate::skips::Prints { duration, head: head_prints, tail_from, tail };
            crate::skips::merge_and_save_prints(&self.dir.join("fingerprints-provider"), &pid, &inc);
            eprintln!("api: idle fingerprints {key}");
        }
        if need_model {
            self.enqueue_pcm(PcmJob { link: core.link.clone(), key: key.to_string(), duration, head, from, samples, idle: true });
        }
        Some(need_prints)
    }

    fn raw_ranges(&self, link: &crate::link::Link, key: &str) -> Option<Value> {
        let local = self.skips.lock().unwrap().get(key).cloned();
        let remote = link.shared("sk", key);
        match (local, remote) {
            (Some(l), Some(r)) => Some(crate::link::merge_skips_values(
                Some(&l),
                Some("1"),
                &r,
                "0",
            )),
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
        let nulls = |intro_refs: Value, credits_refs: Value| {
            json!({
                "intro": Value::Null, "credits": Value::Null,
                "introPrints": intro_refs, "creditsPrints": credits_refs,
            })
        };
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
                        if !irefs.as_array().is_some_and(|a| a.is_empty())
                            || !crefs.as_array().is_some_and(|a| a.is_empty())
                        {
                            return nulls(
                                if irefs.is_null() {
                                    empty.clone()
                                } else {
                                    irefs
                                },
                                if crefs.is_null() { empty } else { crefs },
                            );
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
        for (head, field, flag) in [
            (true, "intro", "introProvisional"),
            (false, "credits", "creditsProvisional"),
        ] {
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
        let i = episodes
            .iter()
            .position(|e| e["mediaKey"].as_str() == Some(target))?;
        Some(
            (i.saturating_sub(2)..(i + 3).min(episodes.len()))
                .filter(|&j| j != i)
                .filter_map(|j| episodes[j]["mediaKey"].as_str().map(str::to_string))
                .collect(),
        )
    }

    fn overlay_skips(&self, core: &Core, key: &str, v: &mut Value) {
        let ranges = self.stored_ranges(core, key);
        if v["intro"].is_null() {
            v["intro"] = ranges["intro"].clone();
        }
        if v["credits"].is_null() {
            v["credits"] = ranges["credits"].clone();
        }
    }

    /// Prints a client sends from audio it decoded during playback ({key, duration, head?, tail?}).
    /// Stored, then compared with neighbouring episodes of the same show; nothing is fetched.
    fn ingest_prints(&self, core: &Core, body: Option<&[u8]>) -> (u16, Value) {
        let err = |e: &str| (400, json!({ "error": e }));
        let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else {
            return err("expected prints");
        };
        let Some(key) = v["key"].as_str().filter(|k| !k.is_empty()) else {
            return err("expected a media key");
        };
        let duration = v["duration"].as_f64().unwrap_or(0.0);
        let prints_of = |o: &Value| -> Vec<u32> {
            o.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|n| n.as_u64().and_then(|u| u32::try_from(u).ok()))
                        .collect()
                })
                .unwrap_or_default()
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
        if head.len() > 6000 || tail.len() > 3000 {
            return err("prints too large");
        }
        if head.is_empty() && tail.is_empty() {
            return err("no prints");
        }
        let cache = self.dir.join("fingerprints-provider");
        let pid = print_id(key);
        // Snapshot only for defaults an older client may omit (duration, tail offset). The merge
        // itself re-reads under the prints lock in `merge_and_save_prints`, so a concurrent idle
        // fetch landing in between retains the wider coverage of both instead of one overwriting
        // the other — and a short tap no longer replaces longer stored prints wholesale: heads
        // union by timeline index, tails by their `tail_from` alignment (see skips::merge_prints).
        let prev = crate::skips::read_prints(&cache, &pid);
        let duration = if duration > 0.0 {
            duration
        } else {
            prev.as_ref().map_or(0.0, |p| p.duration)
        };
        let tail_from = v["tail"]["from"].as_f64().unwrap_or_else(|| {
            prev.as_ref()
                .map_or((duration - 360.0).max(0.0), |p| p.tail_from)
        });
        let prints = crate::skips::Prints {
            duration,
            head,
            tail_from,
            tail,
        };
        if crate::skips::merge_and_save_prints(&cache, &pid, &prints).is_none() {
            return (500, json!({ "error": "couldn't store the prints" }));
        }
        if let Some(ix) = self.index() {
            self.detect_skips(core, &ix, key);
        }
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
            std::thread::Builder::new()
                .name("jasktv-skips-pcm".into())
                .spawn(move || loop {
                    let job = {
                        let mut q = api.pcm_queue.lock().unwrap();
                        while q.is_empty() {
                            q = api.pcm_ready.wait(q).unwrap();
                        }
                        let job = q.pop_front().unwrap();
                        *api.pcm_active.lock().unwrap() = Some((job.key.clone(), job.head));
                        job
                    };
                    api.classify_pcm(
                        job.link,
                        job.key,
                        job.duration,
                        job.head,
                        job.from,
                        job.samples,
                        job.idle,
                    );
                    *api.pcm_active.lock().unwrap() = None;
                })
                .ok();
        }
        let covers = |a_from: f64, a_end: f64, b_from: f64, b_end: f64| {
            a_from <= b_from + 1.0 && a_end >= b_end - 1.0
        };
        let end_of = |from: f64, samples: &[f32]| from + samples.len() as f64 / 32000.0;
        let (from, end) = (job.from, end_of(job.from, &job.samples));
        let mut q = self.pcm_queue.lock().unwrap();
        if q.iter().any(|j| {
            j.key == job.key
                && j.head == job.head
                && covers(j.from, end_of(j.from, &j.samples), from, end)
        }) {
            return true;
        }
        q.retain(|j| {
            !(j.key == job.key
                && j.head == job.head
                && covers(from, end, j.from, end_of(j.from, &j.samples)))
        });
        if q.len() >= 4 {
            if job.idle {
                return false;
            }
            // Playback captures are expensive to reproduce. Drop queued idle work first;
            // an interrupted idle pass will reconsider the missing segment.
            let Some(i) = q.iter().position(|j| j.idle) else {
                return false;
            };
            q.remove(i);
        }
        q.push_back(job);
        self.pcm_ready.notify_one();
        true
    }

    /// A tap segment's 32 kHz PCM (gzipped s16le body; ?k=&duration=&kind=head|tail&from=): queued
    /// for a single background classifier worker so inference never crowds out playback or spikes RAM.
    pub(crate) fn ingest_pcm(
        self: &Arc<Self>,
        core: &Core,
        query: &HashMap<String, String>,
        body: &[u8],
    ) -> (u16, Value) {
        let err = |e: &str| (400, json!({ "error": e }));
        let Some(key) = query.get("k").filter(|k| !k.is_empty()) else {
            return err("expected k");
        };
        let duration = query
            .get("duration")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        let head = query.get("kind").is_none_or(|s| s == "head");
        let from = query
            .get("from")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        let mut raw = Vec::new();
        {
            use std::io::Read as _;
            let mut dec = flate2::read::GzDecoder::new(body);
            if dec.by_ref().take(64 << 20).read_to_end(&mut raw).is_err() {
                return err("couldn't unpack the audio");
            }
        }
        let samples: Vec<f32> = raw
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
            .collect();
        if samples.len() < 30 * 32000 {
            return err("segment too short");
        }
        if !self.enqueue_pcm(PcmJob {
            link: core.link.clone(),
            key: key.clone(),
            duration,
            head,
            from,
            samples,
            idle: false,
        }) {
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
    fn classify_pcm(
        &self,
        link: Arc<crate::link::Link>,
        key: String,
        duration: f64,
        head: bool,
        from: f64,
        samples: Vec<f32>,
        idle: bool,
    ) {
        let seg_end = from + samples.len() as f64 / 32000.0;
        let complete_seg = segment_complete(head, from, seg_end, duration);
        if let Some(prev) = self.model_seg(&key, head) {
            if prev.complete {
                self.refresh_model_refs(&link, &key, head);
                return;
            }
            if !complete_seg && from >= prev.from - 1.0 && seg_end <= prev.end + 1.0 {
                return;
            }
        }
        if let Some(cur) = self.raw_ranges(&link, &key) {
            let (field, srcf) = if head {
                ("intro", "introSrc")
            } else {
                ("credits", "creditsSrc")
            };
            if range_of(&cur[field]).is_some() {
                let src = cur
                    .get(srcf)
                    .and_then(Value::as_str)
                    .or_else(|| cur.get("src").and_then(Value::as_str));
                if src != Some("model") {
                    return;
                }
                match self.model_seg(&key, head) {
                    Some(prev) if prev.complete => {
                        self.refresh_model_refs(&link, &key, head);
                        return;
                    }
                    Some(prev) => {
                        let inside = from >= prev.from - 1.0 && seg_end <= prev.end + 1.0;
                        let wider = seg_end - from > prev.end - prev.from + 1.0 || complete_seg;
                        if inside || !wider {
                            return;
                        }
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
        if idle && crate::skips::playback_wanted() {
            return;
        }
        let mel = crate::skips::efficientat_mel(&samples);
        drop(samples);
        if idle && crate::skips::playback_wanted() {
            return;
        }
        let embs = crate::skips::embed_windows(&mel, 500, 200);
        if embs.is_empty() {
            return;
        }
        let scores: Vec<f32> = embs.iter().map(crate::skips::classify_embedding).collect();
        let smooth: Vec<f32> = (0..scores.len())
            .map(|i| {
                let (a, b) = (i.saturating_sub(2), (i + 3).min(scores.len()));
                scores[a..b].iter().sum::<f32>() / (b - a) as f32
            })
            .collect();
        let max_len = if head { 330.0 } else { 900.0 };
        let mut found: Option<[f64; 2]> = None;
        let mut i = 0;
        while i < smooth.len() {
            if smooth[i] < 0.65 {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < smooth.len() && smooth[j] >= 0.5 {
                j += 1;
            }
            if j - i >= 8 {
                let (mut a, mut b) = (i, j);
                while a > 0 && smooth[a - 1] >= 0.5 {
                    a -= 1;
                }
                let mut cand = [from + a as f64 * 2.0, from + (b - 1) as f64 * 2.0 + 5.0];
                if cand[0] < 3.0 {
                    cand[0] = 0.0;
                }
                if !head && duration > 0.0 && duration - cand[1] < 15.0 {
                    cand[1] = duration;
                }
                cand = [
                    (cand[0] * 10.0).round() / 10.0,
                    (cand[1] * 10.0).round() / 10.0,
                ];
                if cand[1] - cand[0] <= max_len {
                    // Longest qualifying run wins for both: a real title/credits song outlasts
                    // incidental score stings before/after it.
                    if found.is_none_or(|f| cand[1] - cand[0] > f[1] - f[0]) {
                        found = Some(cand);
                    }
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
                if let Some(cand) = found.filter(|c| {
                    if head {
                        c[1] < seg_end - 10.0
                    } else {
                        c[0] > from + 10.0 && c[1] < seg_end - 10.0
                    }
                }) {
                    partial.insert(id, cand);
                } else {
                    partial.remove(&id);
                }
                return;
            }
            partial.remove(&id);
        }
        let Some(cand) = found else { return };
        let prints =
            crate::skips::read_prints(&self.dir.join("fingerprints-provider"), &print_id(&key));
        let (intro, credits, intro_refs, credits_refs, intro_src, credits_src) = if head {
            let refs = prints
                .as_ref()
                .map(|p| range_refs(Some(cand), 0.0, &p.head, 1406))
                .unwrap_or_default();
            (Some(cand), None, refs, Vec::new(), Some("model"), None)
        } else {
            let refs = prints
                .as_ref()
                .map(|p| range_refs(Some(cand), p.tail_from, &p.tail, 1875))
                .unwrap_or_default();
            (None, Some(cand), Vec::new(), refs, None, Some("model"))
        };
        eprintln!(
            "api: model proposed {} for {key}: {cand:?}",
            if head { "intro" } else { "credits" }
        );
        self.store_skips(
            &link,
            &key,
            intro,
            credits,
            intro_refs,
            credits_refs,
            intro_src,
            credits_src,
        );
    }

    /// Intro/credits for provider episodes around the one whose prints just arrived, from their
    /// prints and neighbours' (±2), as the own-library scan does: shared stretches compared, then
    /// picked by agreement. Neighbours are re-detected too, so ranges land on episodes whose own
    /// prints arrived before they had anyone to compare with. The picked stretch's own frames ride
    /// along as references a playing client can live-match.
    fn detect_skips(&self, core: &Core, ix: &Index, target: &str) {
        let Some(rest) = target.strip_prefix("ep|") else {
            return;
        };
        let Some((uid, series_ep)) = rest.split_once('|') else {
            return;
        };
        let Some((series, _)) = series_ep.split_once('/') else {
            return;
        };
        let Some(login) = ix.logins.iter().position(|l| l.uid == uid) else {
            return;
        };
        let episodes = self.provider_episodes(core, ix, login, series, &serde_json::Map::new());
        let Some(i) = episodes
            .iter()
            .position(|e| e["mediaKey"].as_str() == Some(target))
        else {
            return;
        };
        let cache = self.dir.join("fingerprints-provider");
        let load = |e: &Value| {
            e["mediaKey"]
                .as_str()
                .and_then(|k| crate::skips::read_prints(&cache, &print_id(k)))
        };
        for j in i.saturating_sub(2)..(i + 3).min(episodes.len()) {
            // Without a length, the end of a match can't be told from the end of the episode.
            let Some(mine) = load(&episodes[j]).filter(|p| p.duration > 0.0) else {
                continue;
            };
            let (mut intros, mut credits, mut compared) = (Vec::new(), Vec::new(), 0usize);
            for k in j.saturating_sub(2)..(j + 3).min(episodes.len()) {
                if k == j {
                    continue;
                }
                let Some(other) = load(&episodes[k]) else {
                    continue;
                };
                compared += 1;
                let pair = crate::skips::compare(&mine, &other);
                intros.extend(pair.0);
                credits.extend(pair.2);
            }
            if compared == 0 {
                // No neighbours fingerprinted yet: the same theme often opens and closes the episode,
                // so match this episode's head against its own tail (exact audio, no heuristics).
                let frames = |s: f64| (s / crate::skips::STEP).round() as usize;
                if let Some((i2, j2, n)) =
                    crate::skips::shared(&mine.head, &mine.tail, frames(20.0), frames(330.0))
                {
                    let at = |from: f64, i: usize, dur: f64| -> [f64; 2] {
                        let (mut s, mut e) = (
                            from + i as f64 * crate::skips::STEP,
                            from + (i + n) as f64 * crate::skips::STEP,
                        );
                        if s < 3.0 {
                            s = 0.0;
                        }
                        if dur - e < 15.0 {
                            e = dur;
                        }
                        [(s * 10.0).round() / 10.0, (e * 10.0).round() / 10.0]
                    };
                    intros.push(at(0.0, i2, mine.duration));
                    credits.push(at(mine.tail_from, j2, mine.duration));
                    compared = 1;
                }
            }
            let (intro, credits) = (
                crate::skips::pick(&intros, compared),
                crate::skips::pick(&credits, compared),
            );
            if intro.is_none() && credits.is_none() {
                continue;
            }
            let Some(key) = episodes[j]["mediaKey"].as_str() else {
                continue;
            };
            let intro_refs = range_refs(intro, 0.0, &mine.head, 1406);
            let credits_refs = range_refs(credits, mine.tail_from, &mine.tail, 1875);
            self.store_skips(
                &core.link,
                key,
                intro,
                credits,
                intro_refs,
                credits_refs,
                intro.map(|_| "fp"),
                credits.map(|_| "fp"),
            );
        }
    }

    fn store_skips(
        &self,
        link: &Arc<crate::link::Link>,
        key: &str,
        intro: Option<[f64; 2]>,
        credits: Option<[f64; 2]>,
        intro_refs: Vec<u32>,
        credits_refs: Vec<u32>,
        intro_src: Option<&str>,
        credits_src: Option<&str>,
    ) {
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
                (Some(l), Some(r)) => {
                    Some(crate::link::merge_skips_values(Some(l), Some("1"), r, "0"))
                }
                (Some(l), None) => Some(l.clone()),
                (None, Some(r)) => Some(r.clone()),
                (None, None) => None,
            };
            let merged =
                crate::link::merge_skips_values(existing.as_ref(), Some("0"), &incoming, "1");
            if existing.as_ref() == Some(&merged) {
                return;
            }
            m.insert(key.to_string(), merged.clone());
            let tmp = self.dir.join("skips.json.tmp");
            if std::fs::write(
                &tmp,
                Value::Object(m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).to_string(),
            )
            .is_ok()
            {
                let _ = std::fs::rename(&tmp, self.dir.join("skips.json"));
            }
            merged
        };
        eprintln!(
            "api: skips {key}: intro {} credits {}",
            merged["intro"], merged["credits"]
        );
        if link.identity().is_some() {
            let (link, key) = (link.clone(), key.to_string());
            std::thread::spawn(move || {
                if let Err(e) = link.put_record("sk", &key, merged) {
                    eprintln!("api: skips record not synced: {e}");
                }
            });
        }
    }

    /// The core this belongs to, for a thread of its own.
    pub(crate) fn core(&self) -> Option<Arc<Core>> {
        self.core.get()?.upgrade()
    }

    /// The login a playlist of the account plays from.
    pub(crate) fn login_of_playlist(&self, core: &Core, uid: &str) -> Option<String> {
        login_of(core, &format!("live|{uid}|"))
    }

    /// One of the account's playlists on a login.
    pub(crate) fn playlist_of_login(&self, core: &Core, login: &str) -> Option<String> {
        core.provider.logins().into_iter().find(|(k, ..)| k == login).and_then(|(_, _, uids)| uids.into_iter().next())
    }

    /// GET /api/probe?k=[&play=1], answered from a thread of its own: a page asks for a dozen files at once, and a
    /// playlist's are read one at a time.
    pub fn probe_reply(&self, request: tiny_http::Request, query: &HashMap<String, String>) {
        let by = request.remote_addr().map(|a| a.ip());
        let key = query.get("k").cloned().unwrap_or_default();
        // Less than the clients wait themselves (30 s).
        let ask = Ask::of(query, Duration::from_secs(20));
        let core = self.core.get().and_then(std::sync::Weak::upgrade);
        // Most of these wait for their turn: they never use up the places films go out from.
        static ASKING: crate::library::Room = crate::library::Room::new(48);
        crate::library::in_room(&ASKING, request, move |request| {
            let found = core.and_then(|core| {
                let ix = core.api.index()?;
                core.api.probe(&core, &ix, &key, ask, by)
            });
            let (code, body) = found.map_or_else(|| (404, json!({ "error": "can't open that" })), |v| (200, v));
            let mut reply = tiny_http::Response::from_string(body.to_string()).with_status_code(code);
            for (name, value) in [("Content-Type", "application/json; charset=utf-8"), ("Access-Control-Allow-Origin", "*")] {
                reply = reply.with_header(tiny_http::Header::from_bytes(name, value).unwrap());
            }
            let _ = request.respond(reply);
        });
    }

    /// A media key's length and codecs, from ffprobe (once per key). A playlist's file is only opened when `ask` may
    /// have the login (gate.rs): None while it is in use, unless it was read before.
    fn probe(&self, core: &Core, ix: &Index, key: &str, ask: Ask, by: Option<std::net::IpAddr>) -> Option<Value> {
        let known = || {
            let mut v = self.probes.lock().unwrap().get(key)?.clone();
            self.overlay_skips(core, key, &mut v);
            Some(v)
        };
        if let Some(v) = known() {
            return Some(v);
        }
        let Ask::Look(wait) = ask else { return self.read_probe(core, ix, key, ask, by) };
        // Opening an add-on's link can make a paid service fetch the file: not for a look.
        if key.starts_with("add|") {
            return None;
        }
        self.probe_loads.get(key.into(), || {
            if let Some(v) = known() {
                return Some(v);
            }
            let started = Instant::now();
            // The home server reads for every device; a phone couldn't itself.
            if let Some(v) = core.link.in_app().then(|| crate::logins::details(key)).flatten() {
                self.probes.lock().unwrap().insert(key.to_string(), v);
                self.probes_rev.fetch_add(1, Ordering::Relaxed);
                return known();
            }
            self.probe_here(core, ix, key, wait.saturating_sub(started.elapsed()))
        })
    }

    /// Reads it on this device, for whoever asks. Apart from what waits for another device's answer: two devices that
    /// ask each other must not wait for each other.
    fn probe_here(&self, core: &Core, ix: &Index, key: &str, wait: Duration) -> Option<Value> {
        self.probe_loads.get(format!("here|{key}").into(), || {
            if let Some(mut v) = self.probes.lock().unwrap().get(key).cloned() {
                self.overlay_skips(core, key, &mut v);
                return Some(v);
            }
            self.read_probe(core, ix, key, Ask::Look(wait), None)
        })
    }

    /// A file's details for a linked device (home.rs).
    pub(crate) fn details_here(&self, core: &Core, key: &str) -> Option<Value> {
        if key.starts_with("add|") {
            return self.probes.lock().unwrap().get(key).cloned();
        }
        self.probe_here(core, &*self.index()?, key, Duration::from_secs(15))
    }

    fn read_probe(&self, core: &Core, ix: &Index, key: &str, ask: Ask, by: Option<std::net::IpAddr>) -> Option<Value> {
        let (input, agent) = self.source(core, ix, key)?;
        let (_, ffprobe) = crate::skips::tools()?;
        let mut c = std::process::Command::new(ffprobe);
        c.args(["-v", "error", "-show_entries", "format=duration,size,bit_rate:stream=codec_type,codec_name,profile,width,height,color_transfer,channels,channel_layout:stream_tags=language:chapter=start_time,end_time:chapter_tags=title", "-of", "json"]);
        if let Some(a) = &agent {
            c.args(["-user_agent", a]);
        }
        c.arg(&input);
        no_window(&mut c);
        let run = |stop: &gate::Stop, c: &mut std::process::Command| stop.output(c, Duration::from_secs(30));
        let login = login_of(core, key);
        let printed = match (login.as_deref(), ask) {
            (None, _) => run(&gate::Stop::default(), &mut c)?,
            (Some(login), Ask::Play) => {
                let playing = GATE.stream(Some(login), by, core.provider.streams_allowed(login))?;
                run(&playing.stop, &mut c)?
            }
            (Some(login), Ask::Look(wait)) => {
                let lease = background(core, login, Kind::Look, wait)?;
                run(&lease.stop, &mut c)?
            }
            (Some(login), Ask::Idle) => {
                let lease = background(core, login, Kind::Idle, Duration::ZERO)?;
                run(&lease.stop, &mut c)?
            }
        };
        let out: Value = serde_json::from_slice(&printed).ok()?;
        let streams = out["streams"].as_array().cloned().unwrap_or_default();
        let first = |kind: &str| {
            streams
                .iter()
                .find(|s| s["codec_type"] == kind)
                .cloned()
                .unwrap_or(Value::Null)
        };
        let (v, a) = (first("video"), first("audio"));
        let duration: f64 = out["format"]["duration"]
            .as_str()
            .and_then(|d| d.parse().ok())?;
        // HDR from the transfer curve: PQ is HDR10 (or Dolby Vision's base layer), HLG is broadcast HDR.
        let hdr = match v["color_transfer"].as_str() {
            Some("smpte2084") => Some("HDR10"),
            Some("arib-std-b67") => Some("HLG"),
            _ => None,
        };
        let num = |x: &Value| {
            x.as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or(x.as_f64())
        };
        let languages: Vec<Value> = streams
            .iter()
            .filter(|s| s["codec_type"] == "audio")
            .filter_map(|s| s["tags"]["language"].as_str().map(|l| json!(l)))
            .collect();
        let chapters = out["chapters"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                Some((
                    num(&c["start_time"])?,
                    num(&c["end_time"])?,
                    c["tags"]["title"].as_str().unwrap_or("").to_string(),
                ))
            })
            .collect();
        let (intro, credits) = crate::chapter_skips(duration, chapters);
        if intro.is_some() || credits.is_some() {
            eprintln!("api: probe {key}: intro {intro:?} credits {credits:?}");
        }
        let probe = json!({ "duration": duration, "intro": intro, "credits": credits, "video": v["codec_name"], "audio": a["codec_name"], "width": v["width"], "height": v["height"],
            "hdr": hdr, "channels": a["channels"], "layout": a["channel_layout"], "languages": languages,
            "size": num(&out["format"]["size"]), "bitrate": num(&out["format"]["bit_rate"]) });
        self.probes
            .lock()
            .unwrap()
            .insert(key.to_string(), probe.clone());
        self.probes_rev.fetch_add(1, Ordering::Relaxed);
        let mut out = probe;
        self.overlay_skips(core, key, &mut out);
        Some(out)
    }

    /// [`Self::redirected`] as far as it is known without asking the provider, for a login that may be streaming: its
    /// own URL otherwise, which the player follows itself.
    fn known_redirect(&self, input: &str) -> Option<String> {
        self.redirects
            .lock()
            .unwrap()
            .get(input)
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(300))
            .map(|(_, to)| to.clone())
    }

    /// The URL a provider URL redirects to (followed once, kept 5 minutes), or the URL itself. Asking is a connection
    /// to the provider: it is closed again when this returns, and the login must be the caller's (gate.rs).
    fn redirected(&self, input: &str, agent: Option<&str>) -> String {
        if let Some(to) = self.known_redirect(input) {
            return to;
        }
        let host = input.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
        if self.straight.lock().unwrap().contains(&host) {
            return input.to_string();
        }
        let mut b = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(8));
        if let Some(a) = agent {
            b = b.user_agent(a);
        }
        let agent = b.build();
        let reply = agent.get(input).set("Range", "bytes=0-0").call();
        let to = match &reply {
            Ok(r) if (300..400).contains(&r.status()) => r
                .header("Location")
                .filter(|l| l.starts_with("http"))
                .map(str::to_string),
            _ => None,
        };
        let sent = matches!(&reply, Ok(r) if (200..300).contains(&r.status()));
        // Both hold the connection open; the player's own comes next.
        drop(reply);
        drop(agent);
        if sent {
            // That was a stream to this provider. Once per provider, it gets a moment to notice the end of it.
            self.straight.lock().unwrap().insert(host);
            std::thread::sleep(Duration::from_millis(400));
        }
        let Some(to) = to else {
            return input.to_string();
        };
        self.redirects
            .lock()
            .unwrap()
            .insert(input.to_string(), (Instant::now(), to.clone()));
        to
    }

    /// Sends a player straight to a media key's file (a redirect to where the provider keeps it, or this PC's
    /// /media URL), so a player that reads MKV and seeks by byte range (Media Foundation, mpv) plays it as it is.
    /// `prefix`: what core's own addresses start with for this asker (`crate::located`).
    /// `ask`: when another of our devices is on the playlist's last stream, 409 and who it is, instead (logins.rs).
    pub fn direct(&self, core: &Core, request: tiny_http::Request, key: &str, resolve_only: bool, prefix: &str, ask: bool) {
        if let Some(holder) = ask.then(|| crate::logins::holder(core, key)).flatten() {
            let body = json!({ "error": "in use", "holder": holder }).to_string();
            let json = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..]).unwrap();
            let _ = request.respond(tiny_http::Response::from_string(body).with_status_code(409).with_header(json));
            return;
        }
        let by = request.remote_addr().map(|a| a.ip());
        // What core itself runs on this login ends here, before the player is told where to go.
        let free = login_of(core, key).is_none_or(|login| GATE.play(&login, key, by, core.provider.streams_allowed(&login)));
        crate::skips::note_playback();
        if let Some(id) = key.strip_prefix("own:") {
            if id.starts_with("jf-") {
                if resolve_only {
                    let _ = request.respond(match self.jellyfin.base(core, id) {
                        Some(base) => play_from_here(&base),
                        None => tiny_http::Response::empty(404),
                    });
                } else {
                    self.jellyfin.serve(core, request, id);
                }
                return;
            }
            if core.link.in_app()
                && core
                    .media
                    .as_ref()
                    .and_then(|media| media.file(id))
                    .is_none()
                && self.remote_media.contains(core, id)
            {
                if resolve_only {
                    // The client can open this URL directly. Avoid starting the remote
                    // response body just to discover that there is no redirect.
                    let base = self.remote_media.base().unwrap_or_default();
                    let _ = request.respond(play_from_here(&base));
                } else {
                    self.remote_media.serve(core, request, id);
                }
                return;
            }
        }
        let mut added = None;
        if key.starts_with("add|") {
            added = self.addons.link(core, key);
            if let Some((url, headers)) = added.as_ref().filter(|(_, h)| !h.is_empty()) {
                if resolve_only {
                    // "Play it from this address": core asks with the headers it wants.
                    let _ = request.respond(tiny_http::Response::empty(204));
                } else {
                    self.addons.serve(request, url, headers);
                }
                return;
            }
        }
        let host = request
            .headers()
            .iter()
            .find(|h| h.field.equiv("Host"))
            .map(|h| h.value.as_str().to_string())
            .unwrap_or_else(|| "127.0.0.1".into());
        let to = if key.starts_with("add|") {
            added.map(|(url, _)| url)
        } else if key.starts_with("live|") {
            // Its list of parts says at once when there's nothing on it. That is what the player asks for first anyway, so it
            // takes no second connection; a stream that has none isn't looked at here.
            live::direct(core, key).filter(|url| !live_look::empty(core, &key["live|".len()..], url))
        } else if key.starts_with("past|") {
            live_pages::past(core, key).map(|p| p.0)
        } else if key.starts_with("tor:") {
            self.torrent_url(core, key, &host)
        } else if let Some(id) = key.strip_prefix("own:") {
            core.media.as_ref().and_then(|m| m.file(id)).map(|p| {
                format!(
                    "/media/{id}/file.{}",
                    p.extension().and_then(|e| e.to_str()).unwrap_or("mkv")
                )
            })
        } else {
            self.index()
                .and_then(|ix| self.source(core, &ix, key))
                .map(|(input, agent)| {
                    if free {
                        self.redirected(&input, agent.as_deref())
                    } else {
                        self.known_redirect(&input).unwrap_or(input)
                    }
                })
        };
        let reply = match to.and_then(|to| location(&crate::located(prefix, &to))) {
            Some(to) => tiny_http::Response::from_string("")
                .with_status_code(302)
                .with_header(to)
                .with_header(
                    tiny_http::Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap(),
                ),
            None => tiny_http::Response::from_string("can't open that").with_status_code(404),
        };
        let _ = request.respond(reply);
    }

    /// Plays a media key as fragmented MP4 from `start` seconds: the video as it is, the sound as stereo AAC, so a
    /// browser or Media Foundation can play what the provider sends as MKV, TS, AC3 or DTS. ffmpeg runs for as long
    /// as the client reads; the answer goes from its own thread, so long plays don't hold the server's workers.
    /// A new play or a seek ends the same player's one before it (gate.rs).
    pub fn stream(&self, core: &Core, request: tiny_http::Request, key: &str, start: f64) {
        let source = self.index().and_then(|ix| self.source(core, &ix, key));
        let (Some((input, agent)), Some((ffmpeg, _))) = (source, crate::skips::tools()) else {
            let _ = request
                .respond(tiny_http::Response::from_string("can't open that").with_status_code(404));
            return;
        };
        let by = request.remote_addr().map(|a| a.ip());
        let login = login_of(core, key);
        let allowed = login.as_deref().map_or(1, |l| core.provider.streams_allowed(l));
        let playing = GATE.stream(login.as_deref(), by, allowed);
        crate::skips::note_playback();
        let Some(playing) = playing else {
            let _ = request.respond(tiny_http::Response::from_string("too many streams").with_status_code(503));
            return;
        };
        let mut c = std::process::Command::new(ffmpeg);
        c.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        if input.starts_with("http") {
            c.args([
                "-reconnect",
                "1",
                "-reconnect_streamed",
                "1",
                "-reconnect_delay_max",
                "5",
            ]);
            if let Some(a) = &agent {
                c.args(["-user_agent", a]);
            }
        }
        let input = if !input.starts_with("http") {
            input
        } else if playing.look {
            self.redirected(&input, agent.as_deref())
        } else {
            self.known_redirect(&input).unwrap_or(input)
        };
        if start.is_finite() && start > 0.5 {
            c.args(["-ss", &format!("{start:.3}")]);
        }
        c.args(["-i", &input]);
        // Media Foundation and Safari want HEVC tagged hvc1 in MP4 (ffmpeg's default is hev1).
        if self
            .probes
            .lock()
            .unwrap()
            .get(key)
            .is_some_and(|p| p["video"] == "hevc")
        {
            c.args(["-tag:v", "hvc1"]);
        }
        c.args([
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-b:a",
            "192k",
            "-sn",
            "-dn",
            "-f",
            "mp4",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof",
            "pipe:1",
        ]);
        c.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        no_window(&mut c);
        let Some(Some(out)) = playing.stop.spawn(&mut c) else {
            let _ = request.respond(
                tiny_http::Response::from_string("ffmpeg didn't start").with_status_code(500),
            );
            return;
        };
        crate::library::on_its_own(request, move |request| {
            // Killed when this ends: the client went away, or the film did. A client that left while the provider was
            // sending nothing is only noticed at the next byte, so an ffmpeg that stays silent ends too.
            let out = gate::Fed::new(out, playing.stop.clone(), Duration::from_secs(90));
            let _playing = playing;
            let headers = vec![
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"video/mp4"[..]).unwrap(),
                tiny_http::Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap(),
                tiny_http::Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..])
                    .unwrap(),
            ];
            let _ = request.respond(tiny_http::Response::new(
                tiny_http::StatusCode(200),
                headers,
                out,
                None,
                None,
            ));
        });
    }

    // ---- homes --------------------------------------------------------------------------------------------------

    fn rankings(&self, core: &Core, shows: bool) -> Arc<Vec<(&'static str, Vec<i64>)>> {
        let kind = if shows { "shows" } else { "movies" };
        // Nobody to ask.
        if core.tmdb_key().is_empty() && !self.addons.has(core) {
            return Arc::new(ranking_lists(shows).iter().map(|(name, _)| (*name, Vec::new())).collect());
        }
        if let Some((at, r)) = self.rankings.lock().unwrap().get(kind) {
            // One that came back without all its lists is asked for again soon.
            let keep = if r.iter().all(|(_, ids)| !ids.is_empty()) { 6 * 3600 } else { 300 };
            if at.elapsed() < Duration::from_secs(keep) && !r.is_empty() {
                return r.clone();
            }
        }
        let lists = ranking_lists(shows);
        // Cold path only (≤6h cache): the three lists fetch concurrently, pages within a list stay in
        // order and stop at the first failed page, exactly as the sequential version did.
        let started = Instant::now();
        let got: Vec<(&'static str, Vec<i64>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = lists
                .iter()
                .map(|(name, path)| {
                    scope.spawn(move || {
                        let mut ids = Vec::new();
                        for page in 1..=3 {
                            let Some(v) = tmdb(core, path, &format!("page={page}")) else { break };
                            for r in v["results"].as_array().into_iter().flatten() {
                                if let Some(id) = r["id"].as_i64() {
                                    if !ids.contains(&id) {
                                        ids.push(id);
                                    }
                                }
                            }
                        }
                        (*name, ids)
                    })
                })
                .collect();
            handles
                .into_iter()
                .enumerate()
                .map(|(i, h)| h.join().unwrap_or((lists[i].0, Vec::new())))
                .collect()
        });
        eprintln!(
            "api: rankings {kind} fetched {} ids in {:.1}s",
            got.iter().map(|(_, l)| l.len()).sum::<usize>(),
            started.elapsed().as_secs_f32()
        );
        let r = Arc::new(got);
        if r.iter().any(|(_, l)| !l.is_empty()) {
            self.rankings
                .lock()
                .unwrap()
                .insert(kind, (Instant::now(), r.clone()));
        }
        r
    }

    /// The cards of the titles in `rankings`, from the same answers of TMDB's (kept, so this asks nothing new).
    fn listed(&self, core: &Core, shows: bool) -> HashMap<i64, Value> {
        let mut out = HashMap::new();
        for (_, path) in ranking_lists(shows) {
            for page in 1..=3 {
                let Some(v) = tmdb(core, path, &format!("page={page}")) else { break };
                for r in v["results"].as_array().into_iter().flatten() {
                    if let Some(c) = listed_card(r, shows) {
                        out.entry(c["tmdb"].as_i64().unwrap_or(0)).or_insert(c);
                    }
                }
            }
        }
        out
    }

    fn home(&self, core: &Core, ix: &Index, shows: bool, logos: bool, include_all: bool) -> Value {
        let lists = self.rankings(core, shows);
        let snapshot = owned_snapshot(core);
        let owned: Vec<&Owned> = snapshot.iter().filter(|o| o.show == shows).collect();
        let owned_keys: HashSet<&str> = owned.iter().map(|o| o.own_key.as_str()).collect();
        // With add-ons and nothing from a playlist, what TMDB lists: an add-on is only asked when a title is opened.
        let listed = if (if shows { &ix.show_order } else { &ix.movie_order }).is_empty() && self.addons.has(core) {
            self.listed(core, shows)
        } else {
            HashMap::new()
        };
        let card = |id: i64| -> Option<Value> {
            if let Some(c) = listed.get(&id) {
                let mut c = c.clone();
                c["owned"] = json!(owned_keys.contains(own_key(c["title"].as_str().unwrap_or(""), c["year"].as_i64()).as_str()));
                return Some(c);
            }
            let (info, q) = if shows {
                (
                    ix.tv.get(&id)?,
                    ix.shows
                        .get(&id)?
                        .iter()
                        .map(|c| c.quality)
                        .max()
                        .unwrap_or(0),
                )
            } else {
                (
                    ix.movies.get(&id)?,
                    ix.films
                        .get(&id)?
                        .iter()
                        .map(|c| c.quality)
                        .max()
                        .unwrap_or(0),
                )
            };
            let mut c = info_card(info, shows, q);
            c["owned"] = json!(owned_keys.contains(own_key(&info.title, info.year).as_str()));
            Some(c)
        };
        let mut used = HashSet::new();
        let mut pick = |list: &str, count: usize, need_backdrop: bool| -> Vec<Value> {
            let ids = lists
                .iter()
                .find(|(n, _)| *n == list)
                .map(|(_, l)| l.as_slice())
                .unwrap_or_default();
            let mut seen = HashSet::new();
            let available = ids
                .iter()
                .filter_map(|id| card(*id))
                .filter(|c| seen.insert(c["key"].as_str().unwrap_or("").to_string()));
            let mut out = Vec::with_capacity(count);
            // Count available titles before skipping hero picks, preserving their original ranks.
            for (i, mut c) in available.enumerate() {
                if list == "trending" {
                    c["rank"] = json!(i + 1);
                }
                let key = c["key"].as_str().unwrap_or("").to_string();
                if used.contains(&key) || (need_backdrop && c["backdrop"].is_null()) {
                    continue;
                }
                used.insert(key);
                out.push(c);
                if out.len() == count {
                    break;
                }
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
        if shelves.is_empty() {
            // Nobody says what's popular: what the playlists themselves have to show.
            let year = i64::from(jasktv_engine::live::events::date(crate::link::now_ms() / 86_400_000).0);
            for (id, title, ids) in own_shelves(ix, shows, year) {
                let items: Vec<Value> = ids.iter().filter_map(|id| card(*id)).collect();
                featured.extend(items.iter().filter(|c| c["backdrop"].is_string() && c["overview"].is_string()).take(3).cloned());
                if items.len() >= 4 {
                    shelves.push(json!({ "id": id, "title": title, "style": "posters", "items": items }));
                }
            }
            featured.truncate(6);
        }
        if !owned.is_empty() {
            let recent: Vec<Value> = owned.iter().take(20).map(|o| o.card.clone()).collect();
            shelves.insert(shelves.len().min(1), json!({ "id": "server-recent", "title": "Recently added to your server", "style": "posters", "items": recent }));
        }
        // The hero's logo art, from TMDB's details (cached here, so the title page then opens at once).
        if logos {
            // At most six TMDB detail fetches (cached by meta): bounded and in featured order.
            let found: Vec<Option<Value>> = std::thread::scope(|scope| {
                featured
                    .iter()
                    .map(|c| {
                        let id = c["tmdb"].as_i64().unwrap_or(0);
                        scope.spawn(move || details(core, shows, id).map(|d| d["logo"].clone()))
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|h| h.join().ok().flatten())
                    .collect()
            });
            for (c, logo) in featured.iter_mut().zip(found) {
                if let Some(logo) = logo {
                    c["logo"] = logo;
                }
            }
        }
        let order = if shows {
            &ix.show_order
        } else {
            &ix.movie_order
        };
        let all: Vec<Value> = if include_all {
            let from_lists = lists.iter().flat_map(|(_, ids)| ids.iter().copied()).filter(|id| listed.contains_key(id));
            let mut seen = HashSet::new();
            order.iter().take(400).copied().chain(from_lists).filter(|id| seen.insert(*id)).filter_map(card).collect()
        } else {
            Vec::new()
        };
        // Move the finished cards into the response without serializing each Value again.
        let mut home = json!({ "allTitle": if shows { "All shows" } else { "All movies" } });
        home["featured"] = Value::Array(featured);
        home["shelves"] = Value::Array(shelves);
        home["catalogueReady"] = json!(!order.is_empty() || !listed.is_empty());
        home["all"] = Value::Array(all);
        home["owned"] = Value::Array(owned.into_iter().map(|o| o.card.clone()).collect());
        home
    }

    /// The complete merged catalogue for one kind: every provider title (canonical by TMDB id, one card
    /// with both availability flags) plus server titles with no provider match. `playlist` (a login uid)
    /// restricts provider copies to that playlist. Unlike home()'s first-400 grid this is everything.
    fn browse(&self, core: &Core, ix: &Index, query: &HashMap<String, String>) -> Value {
        let shows = matches!(
            query.get("kind").map(String::as_str),
            Some("shows") | Some("show")
        );
        let owned_list = owned_snapshot(core);
        let entries = catalogue_entries(
            ix,
            shows,
            &owned_list,
            query.get("playlist").map(String::as_str),
            "",
            usize::MAX,
        );
        let limit = query
            .get("limit")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(200)
            .clamp(1, 100_000);
        let offset = query
            .get("offset")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        browse_entries(
            entries,
            query.get("scope").map(String::as_str).unwrap_or("all"),
            query.get("q").map(String::as_str).unwrap_or(""),
            query.get("genre").map(String::as_str).unwrap_or(""),
            query.get("sort").map(String::as_str).unwrap_or("title"),
            offset,
            limit,
            shows,
            &owned_list,
        )
    }

    // ---- a title ------------------------------------------------------------------------------------------------

    fn recent_show<'a>(
        ix: &'a Index,
        id: i64,
        positions: &serde_json::Map<String, Value>,
    ) -> Option<&'a ShowCopy> {
        ix.shows.get(&id).and_then(|copies| {
            copies.iter().max_by_key(|c| {
                let prefix = format!("ep|{}|{}/", ix.logins[c.login].uid, c.series);
                let at = positions
                    .iter()
                    .filter(|(k, p)| k.starts_with(&prefix) && meaningful(p))
                    .filter_map(|(_, p)| p["t"].as_i64())
                    .max()
                    .unwrap_or(0);
                (at, c.quality, c.added)
            })
        })
    }

    fn preferred_show(ix: &Index, id: i64, policy: SourcePolicy) -> Option<&ShowCopy> {
        ix.shows.get(&id)?.iter().min_by_key(|c| {
            let name = ix
                .by_series
                .get(&(c.login, c.series.clone()))
                .map(|(_, n, _)| n.as_str())
                .unwrap_or("");
            (policy.rank(name, c.quality as i64, None), -c.added)
        })
    }

    fn title(&self, core: &Core, ix: &Index, show: bool, id: i64, policy: SourcePolicy) -> Value {
        let d = details(core, show, id);
        let info = if show {
            ix.tv.get(&id).cloned()
        } else {
            ix.movies.get(&id).cloned()
        };
        let mut card = title_card(info.as_ref(), d.as_ref(), show, id);
        let positions = self.positions(core);
        let snapshot = owned_snapshot(core);
        let mine: Vec<&Owned> = snapshot
            .iter()
            .filter(|o| o.show == show && o.tmdb == Some(id))
            .collect();
        let own_files: Vec<Value> = mine
            .iter()
            .flat_map(|o| o.files.iter().cloned())
            .map(|mut f| {
                let key = f["mediaKey"].as_str().unwrap_or("").to_string();
                if let Some(p) = positions.get(&key) {
                    f["position"] = p.clone();
                }
                f
            })
            .collect();
        let own_files: Vec<Value> = own_files
            .into_iter()
            .map(|mut f| {
                if let Some(probe) = self
                    .probes
                    .lock()
                    .unwrap()
                    .get(f["mediaKey"].as_str().unwrap_or(""))
                {
                    f["probe"] = probe.clone();
                }
                f
            })
            .collect();
        if let Some(o) = mine.first() {
            if card["poster"].is_null() {
                card = o.card.clone();
            }
        }
        let with_addons = self.addons.has(core);
        let mut out = json!({ "card": card, "details": d, "own": own_files, "addons": with_addons });
        if !show {
            let mut copies: Vec<Value> = ix.films.get(&id).map(|cs| {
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
            if with_addons {
                // An add-on isn't asked for a page, so its row stands for what it would play: when that is what was set or
                // watched last, or there is nothing else.
                let set = pref_value(core, false, id, None).and_then(|p| addons::Key::parse(&p));
                let row = addons::film_copy(id, &positions, set.as_ref(), policy);
                if set.is_some() || row["position"].is_object() || (own_files.is_empty() && copies.is_empty()) {
                    copies.push(row);
                }
            }
            if let Some(f) = own_files
                .iter()
                .chain(copies.iter())
                .filter(|f| meaningful(&f["position"]))
                .max_by_key(|f| f["position"]["t"].as_i64().unwrap_or(0))
                .filter(|f| !finished(&f["position"]))
            {
                let play = json!({"url": f["url"], "title": out["card"]["title"], "mediaKey": f["mediaKey"],
                    "intro": f["intro"], "credits": f["credits"]});
                let mut row = json!({"key": f["mediaKey"], "card": out["card"], "name": out["card"]["title"], "play": play});
                set_progress(&mut row, &f["position"]);
                out["continuation"] = row;
            }
            if out["continuation"].is_null() {
                let pref = pref_value(core, false, id, None);
                let best = own_files.iter().chain(copies.iter()).min_by_key(|f| {
                    (
                        !pref
                            .as_deref()
                            .is_some_and(|p| pref_matches(p, f["mediaKey"].as_str().unwrap_or(""))),
                        policy.rank_row(f),
                    )
                });
                if let Some(f) = best {
                    out["recommended"] = json!({"key": f["mediaKey"], "play": {"url": f["url"], "title": out["card"]["title"],
                        "mediaKey": f["mediaKey"], "intro": f["intro"], "credits": f["credits"]}});
                }
            }
            out["copies"] = json!(copies);
        } else {
            let recent = Self::recent_show(ix, id, &positions);
            let pref = pref_value(core, true, id, None);
            let preferred = pref
                .as_deref()
                .and_then(pref_series)
                .and_then(|(uid, series)| {
                    ix.shows
                        .get(&id)?
                        .iter()
                        .find(|c| ix.logins[c.login].uid == uid && c.series == series)
                })
                .or_else(|| Self::preferred_show(ix, id, policy));
            let mut episodes = preferred
                .map(|c| self.provider_episodes(core, ix, c.login, &c.series, &positions))
                .unwrap_or_default();
            if let Some(c) = recent
                .filter(|c| preferred.is_none_or(|p| p.login != c.login || p.series != c.series))
            {
                // Keep the exact version for a resume, but offer suitable versions of unwatched episodes.
                let prefix = format!("ep|{}|{}/", ix.logins[c.login].uid, c.series);
                if positions
                    .iter()
                    .any(|(k, p)| k.starts_with(&prefix) && meaningful(p))
                {
                    episodes
                        .extend(self.provider_episodes(core, ix, c.login, &c.series, &positions));
                }
            }
            if let Some(copies) = ix.shows.get(&id) {
                for c in copies.iter().filter(|c| {
                    preferred.is_none_or(|p| p.login != c.login || p.series != c.series)
                        && recent.is_none_or(|p| p.login != c.login || p.series != c.series)
                }) {
                    episodes.extend(
                        self.provider_episodes_cached(core, ix, c.login, &c.series, &positions),
                    );
                }
            }
            if with_addons {
                let set = pref.as_deref().and_then(addons::Key::parse);
                episodes = self.with_addon_episodes(core, id, &own_files, episodes, &positions, set, policy);
            }
            let probes = self.probes.lock().unwrap();
            for e in &mut episodes {
                if let Some(probe) = probes.get(e["mediaKey"].as_str().unwrap_or("")) {
                    e["probe"] = probe.clone();
                }
            }
            drop(probes);
            let merged = source_policy::ordered_episodes(
                own_files
                    .into_iter()
                    .chain(episodes.iter().cloned())
                    .collect(),
                policy,
            );
            out["continuation"] = continuation(&out["card"], &merged).unwrap_or(Value::Null);
            if out["continuation"].is_null() && !merged.is_empty() {
                out["recommended"] = episode_choice(&out["card"], &merged, 0, false);
            }
            out["episodes"] = json!(episodes);
        }
        out
    }

    fn series_info(
        &self,
        core: &Core,
        ix: &Index,
        login: usize,
        series: &str,
        fresh: bool,
    ) -> Option<Arc<Value>> {
        let _ = core;
        let l = ix.logins.get(login)?;
        let key = format!("{}|{series}", l.uid);
        let held = self.series.lock().unwrap().get(&key).cloned();
        if let Some((at, v)) = &held {
            if !fresh || at.elapsed() < Duration::from_secs(6 * 3600) {
                return Some(v.clone());
            }
        }
        let file = self.dir.join("series").join(format!(
            "{}-{}.json",
            &crate::provider::source_key("XTREAM", &l.url, &l.user)[..16],
            series.replace(['/', '\\'], "")
        ));
        let disk = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        if let Some(v) = disk {
            let age = std::fs::metadata(&file)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .unwrap_or(Duration::from_secs(6 * 3600));
            if fresh && age >= Duration::from_secs(6 * 3600) {
                self.refresh_series_in_background(l, &key, &file, series);
            }
            let v = Arc::new(v);
            let at = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
            self.series.lock().unwrap().insert(key, (at, v.clone()));
            return Some(v);
        }
        let fetched = self.series_loads.get(file.clone(), || {
            if let Some((at, v)) = self.series.lock().unwrap().get(&key) {
                if !fresh || at.elapsed() < Duration::from_secs(6 * 3600) { return Some(v.clone()); }
            }
            let url = format!("{}/player_api.php?username={}&password={}&action=get_series_info&series_id={series}", l.url,
                crate::search::enc(&l.user), crate::search::enc(&l.pass));
            let mut req = ureq::get(&url).timeout(Duration::from_secs(20));
            if !l.agent.is_empty() { req = req.set("User-Agent", &l.agent); }
            let v = req.call().ok().and_then(|r| r.into_json::<Value>().ok()).filter(|v| v.get("episodes").is_some())?;
            let _ = std::fs::create_dir_all(file.parent().unwrap());
            let tmp = file.with_extension(format!("part{}", std::process::id()));
            if std::fs::write(&tmp, v.to_string()).is_ok() { let _ = std::fs::rename(&tmp, &file); }
            let v = Arc::new(v);
            self.series.lock().unwrap().insert(key.clone(), (Instant::now(), v.clone()));
            Some(v)
        });
        fetched.or_else(|| held.map(|(_, v)| v))
    }

    /// Episodes are already on disk: show them, and refresh an old copy without blocking the page.
    fn refresh_series_in_background(&self, l: &Login, key: &str, file: &Path, series: &str) {
        let now = Instant::now();
        {
            let mut recent = self.series_refreshes.lock().unwrap();
            if recent
                .get(key)
                .is_some_and(|at| now.duration_since(*at) < Duration::from_secs(60))
            {
                return;
            }
            recent.insert(key.to_string(), now);
        }
        let (url, user, pass, agent, file, recent, key) = (
            l.url.clone(),
            l.user.clone(),
            l.pass.clone(),
            l.agent.clone(),
            file.to_path_buf(),
            self.series_refreshes.clone(),
            key.to_string(),
        );
        let series = series.to_string();
        let spawned = std::thread::Builder::new().name("jasktv-series-refresh".into()).spawn(move || {
            let url = format!("{url}/player_api.php?username={}&password={}&action=get_series_info&series_id={series}",
                crate::search::enc(&user), crate::search::enc(&pass));
            let mut req = ureq::get(&url).timeout(Duration::from_secs(15));
            if !agent.is_empty() { req = req.set("User-Agent", &agent); }
            let ok = req.call().ok().and_then(|r| r.into_json::<Value>().ok()).filter(|v| v.get("episodes").is_some());
            if let Some(v) = ok {
                let _ = std::fs::create_dir_all(file.parent().unwrap());
                let tmp = file.with_extension(format!("part{}", std::process::id()));
                if std::fs::write(&tmp, v.to_string()).is_ok() { let _ = std::fs::rename(&tmp, &file); }
            }
            let _ = recent;
        });
        if spawned.is_err() {
            self.series_refreshes.lock().unwrap().remove(&key);
        }
    }

    /// A provider show's episodes in order, each playable, with its saved position.
    fn provider_episodes(
        &self,
        core: &Core,
        ix: &Index,
        login: usize,
        series: &str,
        positions: &serde_json::Map<String, Value>,
    ) -> Vec<Value> {
        let Some(info) = self.series_info(core, ix, login, series, true) else {
            return vec![];
        };
        Self::episodes_from_info(ix, login, series, positions, &info)
    }

    fn episodes_from_info(
        ix: &Index,
        login: usize,
        series: &str,
        positions: &serde_json::Map<String, Value>,
        info: &Value,
    ) -> Vec<Value> {
        let l = &ix.logins[login];
        let source_name = ix
            .by_series
            .get(&(login, series.to_string()))
            .map(|(_, n, _)| n.as_str())
            .unwrap_or("");
        let mut out = Vec::new();
        let seasons: Vec<(i64, &Value)> = match &info["episodes"] {
            Value::Object(m) => m.iter().map(|(k, v)| (k.parse().unwrap_or(0), v)).collect(),
            Value::Array(a) => a
                .iter()
                .enumerate()
                .map(|(i, v)| (i as i64 + 1, v))
                .collect(),
            _ => vec![],
        };
        for (season, list) in seasons {
            for e in list.as_array().into_iter().flatten() {
                let id = text(&e["id"]);
                if id.is_empty() {
                    continue;
                }
                let n = num(&e["episode_num"]);
                let s = if num(&e["season"]) > 0 {
                    num(&e["season"])
                } else {
                    season
                };
                let ext = Some(text(&e["container_extension"]))
                    .filter(|x| !x.is_empty())
                    .unwrap_or_else(|| "mkv".into());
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
        out.sort_by_key(|e| {
            (
                e["season"].as_i64().unwrap_or(0),
                e["episode"].as_i64().unwrap_or(0),
            )
        });
        out
    }

    // ---- positions and Keep watching ---------------------------------------------------------------------------

    /// Every saved position for the main profile: own files ("own:<id>") and the account's ("movie|…", "ep|…").
    fn positions(&self, core: &Core) -> serde_json::Map<String, Value> {
        let mut out = self.own.lock().unwrap().clone();
        core.link.synced(|s| {
            for (k, v) in &s.positions {
                let Some(rest) = k.strip_prefix("main|") else { continue };
                // positions.json is from when these stayed on the device that played them.
                let at = |p: &Value| p["t"].as_i64().unwrap_or(0);
                if out.get(rest).is_none_or(|kept| at(kept) <= at(v)) {
                    out.insert(rest.to_string(), v.clone());
                }
            }
        });
        for (key, value) in self.jellyfin.positions(core) {
            if out.get(&key).and_then(|p| p["t"].as_i64()).unwrap_or(0)
                < value["t"].as_i64().unwrap_or(0)
            {
                out.insert(key, value);
            }
        }
        for (_, value) in out.iter_mut().filter(|(k, _)| k.starts_with("own:")) {
            value["own"] = json!(true);
        }
        out
    }

    /// Where the file of `key` is, for this device to hand on to a TV: the login's stream is this device's from now on.
    pub(crate) fn for_tv(&self, core: &Core, key: &str) -> Option<(String, Option<String>)> {
        let ix = self.index()?;
        let free = login_of(core, key).is_none_or(|login| GATE.play(&login, key, None, core.provider.streams_allowed(&login)));
        crate::skips::note_playback();
        let (url, agent) = self.source(core, &ix, key)?;
        let url = match url.starts_with("http") {
            true if free => self.redirected(&url, agent.as_deref()),
            true => self.known_redirect(&url).unwrap_or(url),
            false => url,
        };
        Some((url, agent))
    }

    /// Keeps how far a film on a TV is, as the player here would.
    pub(crate) fn keep_position(&self, core: &Core, v: &Value) {
        if let Some(Err(e)) = self.index().map(|ix| self.save_position(core, &ix, v)) {
            eprintln!("tv: position not kept: {e}");
        }
    }

    fn save_position(&self, core: &Core, ix: &Index, v: &Value) -> Result<(), String> {
        let key = v["key"].as_str().ok_or("no key")?;
        let (p, d) = (v["p"].as_i64().ok_or("no p")?, v["d"].as_i64().unwrap_or(0));
        let record = json!({ "p": p, "d": d, "t": now_ms() });
        if v["final"] != true {
            crate::skips::note_playback();
        }
        if let Some(login) = login_of(core, key) {
            GATE.heard(&login, key, v["final"] == true);
        }
        if let Some(id) = key.strip_prefix("own:jf-") {
            if !self.jellyfin.contains(core, &format!("jf-{id}")) {
                return Err("unknown Jellyfin item".into());
            }
            self.jellyfin
                .report(core, &format!("jf-{id}"), p, v["final"] == true);
            let full = format!("main|{key}");
            core.link.remember_position(&full, record.clone());
            let urgent = v["final"].as_bool().unwrap_or(false);
            let link = core.link.clone();
            let lan = core.lan.clone();
            std::thread::spawn(move || {
                let _ = link.sync_position(&full, record, urgent, |r| lan.share(r));
            });
            return Ok(());
        }
        let mut parts = key.splitn(3, '|');
        let (kind, uid) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let provider = matches!(kind, "movie" | "ep") && ix.logins.iter().any(|l| l.uid == uid);
        // Your own server's files too: every device sees the same library, so it should see how far you are.
        if !provider && !key.starts_with("own:") && addons::Key::parse(key).is_none() {
            return Err("unknown key".into());
        }
        let full = format!("main|{key}");
        core.link.remember_position(&full, record.clone());
        // A client saves every few seconds while playing. Every account write reaches every signed-in device, so
        // the account gets one at most once a minute, and at once when playback pauses or stops ("final").
        let urgent = v["final"].as_bool().unwrap_or(false);
        // Written to the account off the request: a slow account server mustn't hold the player.
        let link = core.link.clone();
        let lan = core.lan.clone();
        std::thread::spawn(move || {
            if let Err(e) = link.sync_position(&full, record, urgent, |r| lan.share(r)) {
                eprintln!("api: position not synced: {e}");
            }
        });
        Ok(())
    }

    fn watchlist(&self, core: &Core, ix: &Index, activity: &[Value]) -> Vec<Value> {
        let mine = owned_snapshot(core);
        let mut cards = Vec::new();
        let mut seen = HashSet::new();
        core.link.synced(|synced| {
            for ((collection, key), _) in &synced.shared {
                if collection != "fv" {
                    continue;
                }
                let mut parts = key.splitn(3, '|');
                let (Some(kind), Some(uid), Some(id)) = (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                if !matches!(kind, "movie" | "show") {
                    continue;
                }
                let show = kind == "show";
                let tmdb = if uid == "tmdb" {
                    id.parse().ok()
                } else {
                    ix.logins
                        .iter()
                        .position(|l| l.uid == uid)
                        .and_then(|login| {
                            if show {
                                ix.by_series.get(&(login, id.to_string())).and_then(|v| v.0)
                            } else {
                                ix.by_stream.get(&(login, id.to_string())).copied()
                            }
                        })
                };
                let Some(id) = tmdb else { continue };
                if !seen.insert((show, id)) {
                    continue;
                }
                let info = if show {
                    ix.tv.get(&id)
                } else {
                    ix.movies.get(&id)
                };
                if let Some(info) = info {
                    // Best copy quality and the owned mark, as the home shelves carry them: the
                    // watchlist poster's badges draw from the same fields everywhere else.
                    let q = if show {
                        ix.shows
                            .get(&id)
                            .map(|v| v.iter().map(|c| c.quality).max().unwrap_or(0))
                            .unwrap_or(0)
                    } else {
                        ix.films
                            .get(&id)
                            .map(|v| v.iter().map(|c| c.quality).max().unwrap_or(0))
                            .unwrap_or(0)
                    };
                    let mut c = info_card(info, show, q);
                    c["owned"] = json!(mine.iter().any(|o| o.show == show && o.tmdb == Some(id)));
                    cards.push(c);
                } else if let Some(o) = mine.iter().find(|o| o.show == show && o.tmdb == Some(id)) {
                    cards.push(o.card.clone());
                }
            }
        });
        let by_title: HashMap<_, _> = activity
            .iter()
            .filter_map(|row| Some((row["identity"].as_str()?, row)))
            .collect();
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
        cards.sort_by_key(|c| {
            (
                -c["activity"]["updated_at"].as_i64().unwrap_or(0),
                c["title"].as_str().unwrap_or("").to_lowercase(),
            )
        });
        cards
    }

    fn set_watchlist(&self, core: &Core, ix: &Index, value: &Value) -> Result<(), String> {
        let id = value["tmdb"]
            .as_i64()
            .filter(|id| *id > 0)
            .ok_or("missing title id")?;
        let show = value["show"].as_bool().ok_or("missing title type")?;
        let saved = value["saved"].as_bool().ok_or("missing saved state")?;
        let kind = if show { "show" } else { "movie" };
        let canonical = format!("{kind}|tmdb|{id}");
        let mut keys = vec![canonical];
        if show {
            if let Some(copies) = ix.shows.get(&id) {
                keys.extend(
                    copies
                        .iter()
                        .map(|c| format!("{kind}|{}|{}", ix.logins[c.login].uid, c.series)),
                );
            }
        } else if let Some(copies) = ix.films.get(&id) {
            keys.extend(
                copies
                    .iter()
                    .map(|c| format!("{kind}|{}|{}", ix.logins[c.login].uid, c.stream)),
            );
        }
        if saved {
            // Use the existing provider favourite when available, including for Compose clients.
            let key = keys.get(1).unwrap_or(&keys[0]);
            core.link
                .put_and_share("fv", key, json!(true), |r| core.lan.share(r))?;
        } else {
            for key in keys {
                if core.link.shared("fv", &key).is_some() {
                    core.link
                        .remove_and_share("fv", &key, |r| core.lan.share(r))?;
                }
            }
        }
        Ok(())
    }

    /// Set (or clear) the source the user chose for a title/episode in the selector: stored in the
    /// synced "srcpref" collection (per-episode key plus the series-wide one for shows), so Play,
    /// resume-by-recommendation and the selector's Recommended badge all follow the same copy.
    fn set_source_pref(&self, core: &Core, value: &Value) -> Result<(), String> {
        let key = value["key"]
            .as_str()
            .filter(|k| !k.is_empty())
            .ok_or("missing source key")?;
        let id = value["tmdb"]
            .as_i64()
            .filter(|id| *id > 0)
            .ok_or("missing title id")?;
        let show = value["show"].as_bool().ok_or("missing title type")?;
        let saved = value["saved"].as_bool().unwrap_or(true);
        let at = value["season"].as_i64().zip(value["episode"].as_i64());
        let keys = pref_keys(show, id, at);
        if saved {
            for k in &keys {
                core.link
                    .put_and_share("srcpref", k, json!(key), |r| core.lan.share(r))?;
            }
        } else {
            for k in &keys {
                if core.link.shared("srcpref", k).is_some() {
                    core.link
                        .remove_and_share("srcpref", k, |r| core.lan.share(r))?;
                }
            }
        }
        Ok(())
    }

    fn watching(&self, core: &Core, ix: &Index) -> Vec<Value> {
        self.visible_watching(core, &self.activity(core, ix, SourcePolicy::default()))
    }

    fn visible_watching(&self, core: &Core, activity: &[Value]) -> Vec<Value> {
        core.link.synced(|synced| {
            activity
                .iter()
                .filter(|row| {
                    if row["completed"] == true {
                        return false;
                    }
                    let key = format!("main|{}", row["identity"].as_str().unwrap_or(""));
                    let cutoff = synced
                        .shared
                        .get(&("cw".into(), key))
                        .and_then(|v| v["t"].as_i64());
                    cutoff.is_none_or(|t| row["updated_at"].as_i64().unwrap_or(0) > t)
                })
                .take(24)
                .cloned()
                .collect()
        })
    }

    fn dismiss_watching(&self, core: &Core, ix: &Index, value: &Value) -> Result<(), String> {
        let identity = value["identity"].as_str().ok_or("missing title identity")?;
        let at = value["updated_at"]
            .as_i64()
            .filter(|t| *t > 0)
            .ok_or("missing activity timestamp")?;
        let activity = self.activity(core, ix, SourcePolicy::default());
        let latest = activity
            .iter()
            .find(|row| row["identity"] == identity)
            .ok_or("title has no activity")?;
        let at = at.min(latest["updated_at"].as_i64().unwrap_or(at));
        let key = format!("main|{identity}");
        let previous = core
            .link
            .shared("cw", &key)
            .and_then(|v| v["t"].as_i64())
            .unwrap_or(0);
        core.link
            .put_and_share("cw", &key, json!({"t": at.max(previous)}), |r| {
                core.lan.share(r)
            })
    }

    fn activity(&self, core: &Core, ix: &Index, policy: SourcePolicy) -> Vec<Value> {
        let positions = self.positions(core);
        let mut rows: Vec<_> = positions.iter().filter(|(_, v)| meaningful(v)).collect();
        rows.sort_by_key(|(_, v)| -v["t"].as_i64().unwrap_or(0));
        let mine = owned_snapshot(core);
        let index = OwnedIndex::new(&mine);
        let mut out = Vec::new();
        let mut seen_titles = HashSet::new();
        for (key, pos) in rows {
            let candidate = if let Some(id) = key.strip_prefix("own:") {
                index.file(id).map(|(oi, i)| {
                    let o = &mine[oi];
                    let item = json!({"card": o.card, "key": key, "name": o.card["title"], "art": o.card["backdrop"]});
                    let files = o.files.iter().cloned().map(|mut f| {
                        f["position"] = positions.get(f["mediaKey"].as_str().unwrap_or("")).cloned().unwrap_or(Value::Null);
                        f
                    }).collect::<Vec<_>>();
                    let play = own_playing(o, &files[i]);
                    (item, if o.show { files } else { vec![] }, play)
                })
            } else {
                self.provider_watching(core, ix, key, &positions)
            };
            let Some((mut item, mut episodes, play)) = candidate else {
                continue;
            };
            let card = &item["card"];
            let show = card["show"] == true;
            let identity = title_identity(card);
            if !seen_titles.insert(identity.clone()) {
                continue;
            }
            if show {
                if let Some(id) = card["tmdb"].as_i64() {
                    for &oi in index.show_titles(id) {
                        let o = &mine[oi];
                        for mut f in o.files.iter().cloned() {
                            f["position"] = positions
                                .get(f["mediaKey"].as_str().unwrap_or(""))
                                .cloned()
                                .unwrap_or(Value::Null);
                            episodes.push(f);
                        }
                    }
                    if let Some(c) = Self::preferred_show(ix, id, policy) {
                        episodes.extend(
                            self.provider_episodes_cached(core, ix, c.login, &c.series, &positions),
                        );
                    }
                }
                // Watched from an add-on: what comes next can be there too.
                if let Some(k) = addons::Key::parse(key) {
                    let set = pref_value(core, true, k.tmdb, None).and_then(|p| addons::Key::parse(&p));
                    episodes = self.with_addon_episodes(core, k.tmdb, &[], episodes, &positions, set, policy);
                }
                let probes = self.probes.lock().unwrap();
                for e in &mut episodes {
                    if let Some(probe) = probes.get(e["mediaKey"].as_str().unwrap_or("")) {
                        e["probe"] = probe.clone();
                    }
                }
                drop(probes);
                let episodes = source_policy::ordered_episodes(episodes, policy);
                if let Some(row) = continuation(card, &episodes) {
                    item = row;
                } else if let Some(last) = episodes
                    .iter()
                    .filter(|e| meaningful(&e["position"]))
                    .max_by_key(|e| e["position"]["t"].as_i64().unwrap_or(0))
                {
                    item["detail"] = last["label"].clone();
                    item["episode_name"] = last["name"].clone();
                    if let Some(still) = last["still"].as_str().filter(|x| !x.is_empty()) {
                        item["art"] = json!(still);
                    }
                    item["completed"] = json!(finished(&last["position"]));
                    if item["completed"] == true {
                        item["progress"] = json!(1.0);
                    }
                } else if !finished(pos) {
                    set_progress(&mut item, pos);
                }
            } else {
                item["completed"] = json!(finished(pos));
                if !finished(pos) {
                    item["play"] = play;
                    set_progress(&mut item, pos);
                } else {
                    item["progress"] = json!(1.0);
                }
            }
            item["identity"] = json!(identity);
            item["updated_at"] = pos["t"].clone();
            item["state"] = json!(if item["completed"] == true {
                if show {
                    "caught_up"
                } else {
                    "watched"
                }
            } else if item["new_episode"] == true {
                "new_episode"
            } else if item["up_next"] == true {
                "up_next"
            } else {
                "in_progress"
            });
            out.push(item);
        }
        out
    }

    /// A show's episodes with an add-on's among them: those nothing else has, those watched from one, and all of them
    /// when an add-on's version is the show's set source (`set`), which then come first.
    fn with_addon_episodes(
        &self,
        core: &Core,
        id: i64,
        own: &[Value],
        episodes: Vec<Value>,
        positions: &serde_json::Map<String, Value>,
        set: Option<addons::Key>,
        policy: SourcePolicy,
    ) -> Vec<Value> {
        let at = |e: &Value| (e["season"].as_i64(), e["episode"].as_i64());
        let had: HashSet<_> = own.iter().chain(&episodes).map(at).collect();
        // More of what was watched last, unless a version was set.
        let last = || addons::positions_of(positions, true, id).into_values().max_by_key(|(_, p)| p["t"].as_i64()).map(|(k, _)| k);
        let follow = set.clone().or_else(last);
        let mut from = addons::episodes(core, id, positions, follow.as_ref(), policy);
        if set.is_some() {
            for e in &mut from {
                e["set"] = json!(true);
            }
        } else {
            from.retain(|e| e["position"].is_object() || !had.contains(&at(e)));
        }
        from.extend(episodes);
        from
    }

    fn provider_watching(
        &self,
        core: &Core,
        ix: &Index,
        key: &str,
        positions: &serde_json::Map<String, Value>,
    ) -> Option<(Value, Vec<Value>, Value)> {
        if let Some(k) = addons::Key::parse(key) {
            let info = if k.show { ix.tv.get(&k.tmdb) } else { ix.movies.get(&k.tmdb) };
            let d = if info.is_none() { details(core, k.show, k.tmdb) } else { None };
            let card = title_card(info, d.as_ref(), k.show, k.tmdb);
            let title = card["title"].as_str()?.to_string();
            let play = json!({ "url": "", "title": title, "mediaKey": key, "next": [] });
            // Its episodes are put in by `activity`.
            return Some((json!({ "key": key, "card": card, "name": title, "detail": null, "art": card["backdrop"] }), vec![], play));
        }
        let mut parts = key.splitn(3, '|');
        let (kind, uid, id) = (parts.next()?, parts.next()?, parts.next()?);
        let login = ix.logins.iter().position(|l| l.uid == uid)?;
        let l = &ix.logins[login];
        if kind == "movie" {
            let tmdb = *ix.by_stream.get(&(login, id.to_string()))?;
            let info = ix.movies.get(&tmdb)?;
            let copy = ix
                .films
                .get(&tmdb)?
                .iter()
                .find(|c| c.login == login && c.stream == id)?;
            let card = info_card(info, false, copy.quality);
            let play = json!({ "url": format!("{}/movie/{}/{}/{id}.{}", l.url, l.user, l.pass, copy.ext), "title": info.title, "mediaKey": key, "next": [] });
            return Some((
                json!({ "key": key, "card": card, "name": info.title, "detail": null, "art": info.backdrop }),
                vec![],
                play,
            ));
        }
        let (series, _episode) = id.split_once('/')?;
        let (tmdb, name, cover) = ix.by_series.get(&(login, series.to_string()))?.clone();
        let info = tmdb.and_then(|t| ix.tv.get(&t)).cloned();
        // Its title is on its way: not under the playlist's name until then.
        if info.is_none() && self.settling(core) {
            return None;
        }
        let title = info
            .as_ref()
            .map(|i| i.title.clone())
            .unwrap_or_else(|| clean_title(&name));
        let q = tmdb
            .and_then(|t| ix.shows.get(&t))
            .map(|v| v.iter().map(|c| c.quality).max().unwrap_or(0))
            .unwrap_or(0);
        let card = info
            .as_ref()
            .map(|i| info_card(i, true, q))
            .unwrap_or_else(|| {
                json!({ "key": format!("series:{uid}:{series}"), "title": title,
            "poster": cover, "show": true, "originalLanguage": Value::Null, "nsfw": false })
            });
        let episodes = self.provider_episodes_cached(core, ix, login, series, positions);
        Some((
            json!({ "key": key, "card": card, "name": title, "art": info.and_then(|i| i.backdrop) }),
            episodes,
            Value::Null,
        ))
    }

    /// As [provider_episodes], but from the copy already kept when there is one (Keep watching mustn't ask the
    /// provider about twenty shows each time it's drawn).
    fn provider_episodes_cached(
        &self,
        core: &Core,
        ix: &Index,
        login: usize,
        series: &str,
        positions: &serde_json::Map<String, Value>,
    ) -> Vec<Value> {
        let _ = core;
        let l = &ix.logins[login];
        let key = format!("{}|{series}", l.uid);
        let cached = self
            .series
            .lock()
            .unwrap()
            .get(&key)
            .map(|(_, v)| v.clone());
        let info = cached.or_else(|| {
            let file = self.dir.join("series").join(format!(
                "{}-{}.json",
                &crate::provider::source_key("XTREAM", &l.url, &l.user)[..16],
                series.replace(['/', '\\'], "")
            ));
            std::fs::read(file)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .map(Arc::new)
        });
        info.map(|v| Self::episodes_from_info(ix, login, series, positions, &v))
            .unwrap_or_default()
    }
}

/// Who asks what a file is (`Api::probe`).
#[derive(Clone, Copy)]
enum Ask {
    /// The player about to open it: it has the login, like any play.
    Play,
    /// A page showing it, which can wait this long for the login.
    Look(Duration),
    /// Fingerprinting while nothing plays.
    Idle,
}

impl Ask {
    /// `play=1`: the client opens this file next. Otherwise a page is showing it, and waits up to `wait` for the login.
    fn of(query: &HashMap<String, String>, wait: Duration) -> Ask {
        if query.get("play").map(String::as_str) == Some("1") { Ask::Play } else { Ask::Look(wait) }
    }
}

/// The playlist login a media key plays from (`provider::source_key`). None: your own files, a server of yours or a
/// torrent, which have no limit on streams.
fn login_of(core: &Core, key: &str) -> Option<String> {
    let mut parts = key.split('|');
    let (kind, uid) = (parts.next()?, parts.next()?);
    if !matches!(kind, "movie" | "ep" | "live" | "past") {
        return None;
    }
    core.link.synced(|s| {
        let p = s.playlists.get(uid)?;
        let t = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("");
        Some(crate::provider::source_key(t("kind"), t("url"), t("username")))
    })
}

/// A playlist login for background work, once no device of the account is on it (logins.rs) and the account reports no
/// stream open (gate.rs).
fn background(core: &Core, login: &str, kind: Kind, wait: Duration) -> Option<Lease<'static>> {
    GATE.background(login, kind, wait, |free| {
        if core.link.in_app() {
            // The home server knows of every device, and asks the provider itself.
            if let Some(leave) = crate::logins::claim(core, login, kind) {
                return if leave { Leave::Yes } else { Leave::No };
            }
        }
        if !crate::logins::free_of_others(login) {
            return Leave::No;
        }
        // A person asked for a save: a count alone, often our own last stream, doesn't stop it.
        if free || kind == Kind::Save || core.provider.idle_ok(login) {
            Leave::Yes
        } else {
            Leave::Counted
        }
    })
}

/// Whether the library may fetch a copy now (library.rs): one from a playlist only while no more of the account's
/// devices play than leave it a stream.
pub(crate) fn may_save(core: &Arc<Core>, key: Option<&str>, address: &str) -> crate::library::May {
    use crate::library::{May, Permit};
    let Some(login) = key.and_then(|k| login_of(core, k)).or_else(|| core.provider.login_at(address)) else {
        return May::Go(None);
    };
    if core.provider.streams_allowed(&login) > 1 {
        let core = core.clone();
        let full = move || crate::logins::watching(&login) >= core.provider.streams_allowed(&login);
        return if full() { May::Wait } else { May::Go(Some(Permit { stopped: Box::new(full), held: None })) };
    }
    let Some(lease) = background(core, &login, Kind::Save, Duration::ZERO) else { return May::Wait };
    let stop = lease.stop.clone();
    May::Go(Some(Permit { stopped: Box::new(move || stop.stopped()), held: Some(Box::new(lease)) }))
}

/// A Location header for an address from a playlist or a provider. What a header can't carry (spaces, line breaks,
/// letters outside ASCII) is percent-encoded, as browsers do.
fn location(to: &str) -> Option<tiny_http::Header> {
    let mut out = String::with_capacity(to.len());
    for b in to.trim().bytes() {
        if b.is_ascii_graphic() {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    if out.is_empty() {
        return None;
    }
    tiny_http::Header::from_bytes(&b"Location"[..], out.as_bytes()).ok()
}

/// "Play it from this address": the file is on the user's own server at `base`, at home or somewhere else.
fn play_from_here(base: &str) -> tiny_http::Response<std::io::Empty> {
    let place = if at_home(base) { "home" } else { "away" };
    tiny_http::Response::empty(204).with_header(tiny_http::Header::from_bytes(&b"X-Place"[..], place.as_bytes()).unwrap())
}

/// Whether an address is on the home network, so playing from it needs no internet. A Tailscale address (100.64/10)
/// may be next door too, but it can't be told from here.
fn at_home(base: &str) -> bool {
    let host = base.split("://").last().unwrap_or("").split('/').next().unwrap_or("");
    let host = match host.strip_prefix('[') { Some(v6) => v6.split(']').next().unwrap_or(""), None => host.rsplit_once(':').map_or(host, |(h, _)| h) };
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || matches!(ip.segments()[0] & 0xfe00, 0xfc00) || ip.segments()[0] & 0xffc0 == 0xfe80,
        // A bare name or .local is one only the home network knows.
        Err(_) => !host.is_empty() && (!host.contains('.') || host.ends_with(".local") || host.ends_with(".lan") || host.ends_with(".home")),
    }
}

/// The home server's answer to an app about a schedule: the same for every device, and there it's made once for them all.
fn at_the_server(core: &Core, what: &str) -> Option<Value> {
    let got = core.link.in_app().then(|| crate::logins::fetch(core, &format!("/api/live/{what}"), Duration::from_secs(8)))??;
    serde_json::from_slice(&got.body).ok()
}

/// The home server's answer as this device's: without the files on the server itself, which come by another way
/// (remote_media.rs).
fn lent(mut v: Value) -> Value {
    let own = |key: &Value| key.as_str().is_some_and(|k| k.starts_with("own:"));
    let theirs = |row: &Value| own(&row["key"]) || own(&row["mediaKey"]) || own(&row["play"]["mediaKey"]);
    if let Some(rows) = v.as_array_mut() {
        rows.retain(|r| !theirs(r));
    }
    if v.is_object() {
        for list in ["watching", "episodes"] {
            if let Some(rows) = v.get_mut(list).and_then(Value::as_array_mut) {
                rows.retain(|r| !theirs(r));
            }
        }
        for list in ["owned", "own"] {
            if v[list].is_array() {
                v[list] = json!([]);
            }
        }
        if v.get("continuation").is_some_and(theirs) {
            v["continuation"] = Value::Null;
        }
    }
    v
}

fn title_identity(card: &Value) -> String {
    let kind = if card["show"] == true {
        "show"
    } else {
        "movie"
    };
    card["tmdb"]
        .as_i64()
        .map(|id| format!("{kind}|tmdb|{id}"))
        .unwrap_or_else(|| card["key"].as_str().unwrap_or("").to_string())
}

// Positions and durations are milliseconds, matching Compose's PlaybackPosition.
/// Synced-store keys for a title's set source: the per-episode key (shows) and the series-wide
/// one that applies to every episode of the show; films have just their own key.
fn pref_keys(show: bool, id: i64, at: Option<(i64, i64)>) -> Vec<String> {
    if show {
        let mut v = vec![format!("show|{id}")];
        if let Some((s, e)) = at {
            v.push(format!("show|{id}|{s}|{e}"));
        }
        v
    } else {
        vec![format!("movie|{id}")]
    }
}

/// The user's set source media key for a title/episode, episode-specific beating series-wide.
fn pref_value(core: &Core, show: bool, id: i64, at: Option<(i64, i64)>) -> Option<String> {
    for k in pref_keys(show, id, at).iter().rev() {
        if let Some(s) = core
            .link
            .shared("srcpref", k)
            .and_then(|v| v.as_str().map(str::to_owned))
        {
            return Some(s);
        }
    }
    None
}

/// Does this row's media key belong to the set source? Exact for films and server files; a show
/// preference names one episode of a series copy, so every episode of that copy matches.
fn pref_matches(pref: &str, key: &str) -> bool {
    if let Some(set) = addons::Key::parse(pref) {
        return addons::Key::parse(key).is_some_and(|k| set.same_copy(&k));
    }
    pref == key
        || pref
            .split_once('/')
            .is_some_and(|(head, _)| key.starts_with(&format!("{head}/")))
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
    // A short look at a provider's copy is often only a look; a file of your own was chosen.
    let minimum = if p["own"] == true {
        30_000
    } else if d > 0 {
        (d / 10).clamp(30_000, 120_000)
    } else {
        120_000
    };
    finished(p) || p["p"].as_i64().unwrap_or(0) >= minimum
}

fn merge_episodes(episodes: Vec<Value>) -> Vec<Value> {
    let mut merged = std::collections::BTreeMap::<_, Value>::new();
    for e in episodes {
        let season = e["season"].as_i64().unwrap_or(0);
        let key = (season == 0, season, e["episode"].as_i64().unwrap_or(0));
        let at = |e: &Value| {
            if meaningful(&e["position"]) {
                e["position"]["t"].as_i64().unwrap_or(0)
            } else {
                0
            }
        };
        let old = merged.entry(key).or_insert_with(|| e.clone());
        if at(&e) > at(old) {
            *old = e;
        }
    }
    merged.into_values().collect()
}

fn set_progress(row: &mut Value, pos: &Value) {
    let (p, d) = (
        pos["p"].as_i64().unwrap_or(0),
        pos["d"].as_i64().unwrap_or(0),
    );
    row["progress"] = json!(if d > 0 {
        (p as f64 / d as f64).clamp(0.0, 1.0)
    } else {
        0.0
    });
    row["left"] = json!((d > p).then(|| {
        let m = ((d - p) / 60_000).max(1);
        if m >= 60 {
            format!("{}h {}m left", m / 60, m % 60)
        } else {
            format!("{m}m left")
        }
    }));
    if row["play"].is_object() {
        row["play"]["start"] = json!(p);
    }
}

fn continuation(card: &Value, episodes: &[Value]) -> Option<Value> {
    let (index, latest) = episodes
        .iter()
        .enumerate()
        .filter(|(_, e)| meaningful(&e["position"]))
        .max_by_key(|(_, e)| e["position"]["t"].as_i64().unwrap_or(0))?;
    let up_next = finished(&latest["position"]);
    let index = if up_next {
        (index + 1..episodes.len()).find(|&i| !finished(&episodes[i]["position"]))?
    } else {
        index
    };
    let mut row = episode_choice(card, episodes, index, up_next);
    row["new_episode"] = json!(
        up_next
            && episodes[index]["added"].as_i64().unwrap_or(0)
                > latest["position"]["t"].as_i64().unwrap_or(0)
            && card["status"] == "Running"
    );
    Some(row)
}

fn episode_choice(card: &Value, episodes: &[Value], index: usize, up_next: bool) -> Value {
    let e = &episodes[index];
    let playing = |e: &Value| {
        json!({"url": e["url"], "title": format!("{} · {}", e["label"].as_str().unwrap_or(""), e["name"].as_str().unwrap_or("")),
        "subtitle": card["title"], "mediaKey": e["mediaKey"], "intro": e["intro"], "credits": e["credits"],
        "tmdb": card["tmdb"], "show": true, "season": e["season"], "episode": e["episode"]})
    };
    let mut play = playing(e);
    play["next"] = json!(episodes[index + 1..]
        .iter()
        .map(playing)
        .collect::<Vec<_>>());
    let mut row = json!({"key": e["mediaKey"], "card": card, "name": card["title"], "detail": e["label"],
        "art": e["still"].as_str().or(card["backdrop"].as_str()), "episode_name": e["name"], "play": play, "up_next": up_next,
        "season": e["season"], "episode": e["episode"], "progress": 0.0});
    if meaningful(&e["position"]) && !finished(&e["position"]) {
        set_progress(&mut row, &e["position"]);
    }
    row
}

/// A provider version as people tell them apart, from the tag before its name's " - " (the Android app's
/// `versionLabel`): "4K-ES-HDR - …" → "Spanish · HDR · 4K", "4K-NF - …" → "Netflix · 4K". Untagged: the quality, else "".
fn version_label(name: &str, quality: Option<&str>) -> (String, i32) {
    const LANG: &[(&str, &str)] = &[
        ("EN", "English"),
        ("ENG", "English"),
        ("GR", "Greek"),
        ("SE", "Swedish"),
        ("AL", "Albanian"),
        ("DE", "German"),
        ("IT", "Italian"),
        ("FR", "French"),
        ("ES", "Spanish"),
        ("PL", "Polish"),
        ("NL", "Dutch"),
        ("AR", "Arabic"),
        ("PT", "Portuguese"),
        ("TR", "Turkish"),
        ("IN", "Hindi"),
        ("IR", "Persian"),
        ("RU", "Russian"),
        ("DK", "Danish"),
        ("NO", "Norwegian"),
        ("FI", "Finnish"),
        ("SC", "Nordic"),
        ("KR", "Korean"),
        ("JP", "Japanese"),
        ("CN", "Chinese"),
        ("HU", "Hungarian"),
        ("RO", "Romanian"),
        ("CZ", "Czech"),
        ("EXYU", "Ex-Yu"),
    ];
    const WORDS: &[(&str, &str)] = &[
        ("NF", "Netflix"),
        ("PCOK", "Peacock"),
        ("AMZN", "Prime Video"),
        ("AMZ", "Prime Video"),
        ("ATVP", "Apple TV+"),
        ("DSNP", "Disney+"),
        ("HMAX", "Max"),
        ("MAX", "Max"),
        ("PMTP", "Paramount+"),
        ("HULU", "Hulu"),
        ("STAN", "Stan"),
        ("SUBS", "subtitles"),
        ("DUB", "dubbed"),
        ("MULTI", "multi-language"),
        ("TOP", "Top picks"),
    ];
    const RES: &[&str] = &[
        "4K", "8K", "FHD", "HD", "UHD", "QHD", "1080P", "720P", "1440P", "2160P", "4320P", "SD",
    ];
    let tag = name
        .split_once(" - ")
        .map(|(t, _)| t.trim())
        .filter(|t| !t.is_empty() && t.len() <= 12 && !t.chars().any(char::is_lowercase));
    let parts: Vec<&str> = tag
        .map(|t| t.split(['-', ' ']).filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    let res = parts.iter().find(|p| RES.contains(p)).copied().or(quality);
    let find =
        |t: &[(&str, &'static str)], p: &str| t.iter().find(|(k, _)| *k == p).map(|(_, v)| *v);
    let mut words: Vec<&str> = parts
        .iter()
        .filter(|p| !RES.contains(p))
        .map(|p| find(LANG, p).or(find(WORDS, p)).unwrap_or(p))
        .collect();
    words.extend(res);
    // English first, then untagged (usually English), then other languages.
    // English alone first, then English with another language, then untagged (usually English), then the rest.
    let langs: Vec<&&str> = parts.iter().filter(|p| find(LANG, p).is_some()).collect();
    let english = langs.iter().any(|p| **p == "EN" || **p == "ENG");
    let order = if english && langs.len() == 1 {
        0
    } else if english {
        1
    } else if langs.is_empty() {
        2
    } else {
        3
    };
    (words.join(" · "), order)
}

fn quality_label(q: i32) -> Option<&'static str> {
    match q {
        q if q >= 500 => Some("8K"),
        q if q >= 400 => Some("4K"),
        q if q >= 350 => Some("1440p"),
        q if q >= 300 => Some("1080p"),
        q if q >= 200 => Some("720p"),
        q if q >= 100 => Some("SD"),
        _ => None,
    }
}

/// "Silo - S01E02 - Holston's Pick" → "Holston's Pick".
fn episode_name(raw: &str) -> String {
    let t = raw.trim();
    // Only ASCII letters: the capitals of others can be longer, and a place in `up` is used in `t`.
    let up = t.to_ascii_uppercase();
    let bytes = up.as_bytes();
    for i in 0..bytes.len().saturating_sub(3) {
        if bytes[i] == b'S' && bytes[i + 1].is_ascii_digit() {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j < bytes.len()
                && bytes[j] == b'E'
                && bytes.get(j + 1).is_some_and(u8::is_ascii_digit)
            {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let rest = t[j..]
                    .trim_start_matches(|c: char| c == ' ' || c == '-' || c == ':' || c == '.')
                    .trim();
                return if rest.is_empty() {
                    t.to_string()
                } else {
                    rest.to_string()
                };
            }
        }
    }
    t.to_string()
}

fn info_card(i: &Info, show: bool, quality: i32) -> Value {
    json!({ "key": format!("{}:{}", if show { "show" } else { "movie" }, i.tmdb), "title": i.title, "poster": i.poster, "backdrop": i.backdrop,
        "year": i.year, "rating": i.rating, "overview": i.overview, "tmdb": i.tmdb, "show": show, "network": i.network, "networkLogo": i.network_logo,
        "status": i.status, "quality": quality, "genres": i.genres, "originalLanguage": i.original_language, "nsfw": i.nsfw })
}

/// A title's card: the catalogue's, else made from TMDB's details of it.
fn title_card(info: Option<&Info>, d: Option<&Value>, show: bool, id: i64) -> Value {
    let key = format!("{}:{id}", if show { "show" } else { "movie" });
    match (info, d) {
        (Some(i), _) => info_card(i, show, 0),
        (None, Some(d)) => json!({ "key": key, "title": d["title"], "poster": d["poster"],
            "backdrop": d["backdrop"], "year": d["year"], "rating": d["tmdbScore"], "overview": d["overview"], "tmdb": id, "show": show,
            "genres": d["genres"], "originalLanguage": d["originalLanguage"], "nsfw": d["nsfw"].as_bool().unwrap_or(false) }),
        (None, None) => json!({ "key": key, "tmdb": id, "show": show, "originalLanguage": Value::Null, "nsfw": false }),
    }
}

/// A title in one of TMDB's lists, as a card.
fn listed_card(r: &Value, show: bool) -> Option<Value> {
    let id = r["id"].as_i64()?;
    let title = r[if show { "name" } else { "title" }].as_str().filter(|t| !t.is_empty())?;
    let date = r[if show { "first_air_date" } else { "release_date" }].as_str();
    Some(json!({ "key": format!("{}:{id}", if show { "show" } else { "movie" }), "title": title, "poster": img(Some(r["poster_path"].as_str()?), "w342"),
        "backdrop": img(r["backdrop_path"].as_str(), "w1280"), "year": date.and_then(|d| d.get(..4)).and_then(|y| y.parse::<i64>().ok()),
        "rating": r["vote_average"].as_f64().filter(|r| *r > 0.0), "overview": r["overview"], "tmdb": id, "show": show, "quality": 0,
        "genres": [], "originalLanguage": r["original_language"], "nsfw": r["adult"].as_bool().unwrap_or(false), "owned": false }))
}

// ---- your own media --------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Owned {
    card: Value,
    show: bool,
    tmdb: Option<i64>,
    own_key: String,
    title_lower: String,
    files: Vec<Value>,
}

/// Per-activity-pass lookup tables over the owned snapshot: file id → (owned title index, file
/// index), and show TMDB id → owned show indices in snapshot order. Avoids scanning every owned
/// title/file for each position in activity().
struct OwnedIndex<'a> {
    files: HashMap<&'a str, (usize, usize)>,
    shows: HashMap<i64, Vec<usize>>,
}

impl<'a> OwnedIndex<'a> {
    fn new(owned: &'a [Owned]) -> Self {
        let mut files = HashMap::new();
        let mut shows: HashMap<i64, Vec<usize>> = HashMap::new();
        for (oi, o) in owned.iter().enumerate() {
            for (fi, f) in o.files.iter().enumerate() {
                if let Some(id) = f["id"].as_str() {
                    // First occurrence, matching the previous linear find_map/position scans.
                    files.entry(id).or_insert((oi, fi));
                }
            }
            if o.show {
                if let Some(tmdb) = o.tmdb {
                    shows.entry(tmdb).or_default().push(oi);
                }
            }
        }
        Self { files, shows }
    }

    fn file(&self, id: &str) -> Option<(usize, usize)> {
        self.files.get(id).copied()
    }

    fn show_titles(&self, tmdb: i64) -> &[usize] {
        self.shows.get(&tmdb).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// Your own titles, newest first: a film per file, a show per series with its episodes (the desktop's `ServerMedia`).
fn media_files(core: &Core) -> Vec<crate::media::MediaFile> {
    let mut files = core
        .media
        .as_ref()
        .map(|media| media.list_full())
        .unwrap_or_default();
    files.extend(core.api.jellyfin.files(core));
    if core.link.in_app() {
        let local_ids: HashSet<_> = files.iter().map(|f| f.id.clone()).collect();
        files.extend(
            core.api
                .remote_media
                .files(core)
                .into_iter()
                .filter(|f| !local_ids.contains(&f.id)),
        );
    }
    files
}

fn owned_file_quality(
    file: &crate::media::MediaFile,
    name: &str,
    probes: &HashMap<String, Value>,
) -> i32 {
    let dims = probes.get(&format!("own:{}", file.id));
    let width = file
        .video_width
        .or_else(|| dims.and_then(|v| v["width"].as_i64()))
        .unwrap_or(0);
    let height = file
        .video_height
        .or_else(|| dims.and_then(|v| v["height"].as_i64()))
        .unwrap_or(0);
    let actual = resolution_quality(width, height);
    if actual > 0 {
        actual
    } else {
        quality(name)
    }
}

/// Files grouped by title (a film per file, a show per series), in first-appearance order, files in
/// input order within a group. (The sort into episode order happens in build_owned, as before.)
fn group_owned_files<'a>(
    files: &'a [crate::media::MediaFile],
) -> Vec<(String, Vec<&'a crate::media::MediaFile>)> {
    let mut groups: Vec<(String, Vec<&crate::media::MediaFile>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for f in files {
        let key = if f.kind == "episode" {
            format!(
                "show:{}",
                f.tmdb
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| f.guess_title.to_lowercase())
            )
        } else {
            format!(
                "own:{}",
                f.tmdb
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| f.id.clone())
            )
        };
        match index.get(&key) {
            Some(&i) => groups[i].1.push(f),
            None => {
                index.insert(key.clone(), groups.len());
                groups.push((key, vec![f]));
            }
        }
    }
    groups
}

/// Bitwise equality for the optional float fields, so an unchanged catalogue is never mistaken for
/// changed metadata (including NaN values).
fn same_opt_f64(a: Option<f64>, b: Option<f64>) -> bool {
    a.map(f64::to_bits) == b.map(f64::to_bits)
}
fn same_opt_range(a: Option<[f64; 2]>, b: Option<[f64; 2]>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.map(f64::to_bits) == b.map(f64::to_bits),
        _ => a.is_none() && b.is_none(),
    }
}

/// MediaFile has no PartialEq in media.rs; compare every field so refreshes can tell an identical
/// catalogue from changed files without hashing/serializing whole Value trees.
fn same_media_file(a: &crate::media::MediaFile, b: &crate::media::MediaFile) -> bool {
    a.id == b.id
        && a.path == b.path
        && a.size == b.size
        && a.video_width == b.video_width
        && a.video_height == b.video_height
        && a.kind == b.kind
        && a.guess_title == b.guess_title
        && a.guess_year == b.guess_year
        && a.alt_title == b.alt_title
        && a.season == b.season
        && a.episode == b.episode
        && a.tmdb == b.tmdb
        && a.title == b.title
        && a.year == b.year
        && a.poster == b.poster
        && a.backdrop == b.backdrop
        && a.overview == b.overview
        && a.manual == b.manual
        && a.added == b.added
        && a.genres == b.genres
        && same_opt_f64(a.rating, b.rating)
        && a.ep_title == b.ep_title
        && a.still == b.still
        && a.ep_overview == b.ep_overview
        && a.details == b.details
        && a.original_language == b.original_language
        && a.nsfw == b.nsfw
        && a.meta_version == b.meta_version
        && same_opt_range(a.intro, b.intro)
        && same_opt_range(a.credits, b.credits)
        && same_opt_f64(a.duration, b.duration)
        && a.skips == b.skips
}

fn same_media_files(a: &[crate::media::MediaFile], b: &[crate::media::MediaFile]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_media_file(a, b))
}

/// Whether replacing visible `old` files with `new` changes the derived owned snapshot's file input.
/// `None` means no visible catalogue entry (the same input as an empty file list).
fn owned_files_changed(
    old: Option<&[crate::media::MediaFile]>,
    new: &[crate::media::MediaFile],
) -> bool {
    match old {
        Some(old) => !same_media_files(old, new),
        None => !new.is_empty(),
    }
}

/// Everything the owned snapshot depends on: every MediaFile field build_owned reads, plus probe
/// dimensions (order-independent, as HashMap iteration is). Media scans/metadata refreshes and
/// Jellyfin/remote-media refreshes all land in these inputs before the next build.
fn owned_fingerprint(files: &[crate::media::MediaFile], probes: &HashMap<String, Value>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    files.len().hash(&mut h);
    for f in files {
        f.id.hash(&mut h);
        f.kind.hash(&mut h);
        f.tmdb.hash(&mut h);
        f.guess_title.hash(&mut h);
        f.season.hash(&mut h);
        f.episode.hash(&mut h);
        f.title.hash(&mut h);
        f.year.hash(&mut h);
        f.poster.hash(&mut h);
        f.backdrop.hash(&mut h);
        f.rating.map(|r| r.to_bits()).hash(&mut h);
        f.overview.hash(&mut h);
        f.genres.hash(&mut h);
        f.original_language.hash(&mut h);
        f.nsfw.hash(&mut h);
        f.added.hash(&mut h);
        f.path.hash(&mut h);
        f.ep_title.hash(&mut h);
        f.still.hash(&mut h);
        f.ep_overview.hash(&mut h);
        f.intro.map(|v| v.map(|x| x.to_bits())).hash(&mut h);
        f.credits.map(|v| v.map(|x| x.to_bits())).hash(&mut h);
        f.video_width.hash(&mut h);
        f.video_height.hash(&mut h);
    }
    let mut probes_hash = 0u64;
    for (k, v) in probes {
        let mut e = std::collections::hash_map::DefaultHasher::new();
        k.hash(&mut e);
        v["width"].as_i64().unwrap_or(0).hash(&mut e);
        v["height"].as_i64().unwrap_or(0).hash(&mut e);
        probes_hash = probes_hash.wrapping_add(e.finish());
    }
    probes_hash.hash(&mut h);
    h.finish()
}

fn build_owned(files: &[crate::media::MediaFile], probes: &HashMap<String, Value>) -> Vec<Owned> {
    let mut out: Vec<(Owned, i64)> = group_owned_files(files).into_iter().map(|(key, mut group)| {
        group.sort_by_key(|f| (f.season.unwrap_or(0), f.episode.unwrap_or(0)));
        let f = group[0];
        let show = f.kind == "episode";
        let files: Vec<Value> = group.iter().map(|g| {
            let name = g.path.rsplit(['\\', '/']).next().unwrap_or("video.mkv");
            let label = if show { format!("S{} E{}", g.season.unwrap_or(1), g.episode.unwrap_or(0)) } else { name.to_string() };
            json!({ "id": g.id, "label": label, "season": g.season, "episode": g.episode, "name": g.ep_title, "still": g.still, "overview": g.ep_overview,
                "url": if g.id.starts_with("jf-") { format!("/api/direct?k={}", crate::search::enc(&format!("own:{}", g.id))) } else { format!("/media/{}/{}", g.id, crate::search::enc(name).replace('+', "%20")) }, "mediaKey": format!("own:{}", g.id),
                "intro": g.intro, "credits": g.credits, "quality": owned_file_quality(g, name, probes), "sourceName": name, "added": g.added })
        }).collect();
        let title = f.title.clone().unwrap_or_else(|| f.guess_title.clone());
        let year = f.year.map(i64::from);
        let original_language = group.iter().find_map(|g| g.original_language.as_ref().filter(|s| !s.is_empty())).cloned();
        let nsfw = group.iter().any(|g| g.nsfw);
        let card = json!({ "key": format!("own-{key}"), "title": title, "poster": f.poster, "backdrop": f.backdrop, "year": year, "rating": f.rating,
            "overview": f.overview, "tmdb": f.tmdb, "show": show, "genres": f.genres, "originalLanguage": original_language, "nsfw": nsfw, "quality": files.iter().filter_map(|file| file["quality"].as_i64()).max().unwrap_or(0), "added": group.iter().map(|g| g.added).max().unwrap_or(0), "mine": true });
        (Owned { card, show, tmdb: f.tmdb, own_key: own_key(&title, year), title_lower: title.to_lowercase(), files }, group.iter().map(|g| g.added).max().unwrap_or(0))
    }).collect();
    out.sort_by_key(|(_, added)| -*added);
    out.into_iter().map(|(o, _)| o).collect()
}

/// The owned catalogue, shared: rebuilt only when its fingerprinted inputs change (media files from
/// local/Jellyfin/remote-media, or probe dimensions), instead of re-grouping and re-serializing every
/// file on every call. Callers borrow the snapshot and clone only the cards/files they return.
/// The per-source revisions the owned snapshot depends on, bumped at every mutation of those inputs
/// (media files/metadata, Jellyfin catalog/connections, remote-media library, probe dimensions).
#[derive(Clone, Copy, PartialEq, Eq)]
struct OwnedRevs {
    local: u64,
    jellyfin: u64,
    remote: u64,
    probes: u64,
}

fn owned_revisions(core: &Core) -> OwnedRevs {
    OwnedRevs {
        local: core.media.as_ref().map(|m| m.revision()).unwrap_or(0),
        jellyfin: core.api.jellyfin.revision(core),
        remote: if core.link.in_app() {
            core.api.remote_media.revision(core)
        } else {
            0
        },
        probes: core.api.probes_rev.load(Ordering::Relaxed),
    }
}

fn owned_cached(core: &Core, revs: OwnedRevs) -> Option<Arc<Vec<Owned>>> {
    let cache = core.api.owned_cache.lock().unwrap();
    match cache.as_ref() {
        Some((held, snapshot)) if *held == revs => {
            core.api.owned_hits.fetch_add(1, Ordering::Relaxed);
            Some(snapshot.clone())
        }
        _ => None,
    }
}

/// The owned catalogue, shared: an unchanged revision tuple returns the cached snapshot without
/// cloning or hashing every file. Rebuilds are single-flighted on owned_build (the cache lock itself
/// is only ever held briefly); the fingerprint is still computed on the rebuild path and logged under
/// JASKTV_OWNED_DEBUG as a cross-check of the revisions.
fn owned_snapshot(core: &Core) -> Arc<Vec<Owned>> {
    let started = Instant::now();
    core.api.owned_calls.fetch_add(1, Ordering::Relaxed);
    if let Some(snapshot) = owned_cached(core, owned_revisions(core)) {
        if core.api.owned_debug {
            eprintln!(
                "owned: hit in {:.1}us (calls {}, hits {})",
                started.elapsed().as_secs_f32() * 1e6,
                core.api.owned_calls.load(Ordering::Relaxed),
                core.api.owned_hits.load(Ordering::Relaxed)
            );
        }
        return snapshot;
    }
    let _build = core.api.owned_build.lock().unwrap();
    let revs = owned_revisions(core);
    if let Some(snapshot) = owned_cached(core, revs) {
        return snapshot;
    }
    let files = media_files(core);
    let probes = core.api.probes.lock().unwrap().clone();
    let snapshot = Arc::new(build_owned(&files, &probes));
    if core.api.owned_debug {
        eprintln!("owned: rebuilt {} files into {} titles in {:.1}ms (fingerprint {:#x}, calls {}, hits {})", files.len(), snapshot.len(),
            started.elapsed().as_secs_f32() * 1000.0, owned_fingerprint(&files, &probes),
            core.api.owned_calls.load(Ordering::Relaxed), core.api.owned_hits.load(Ordering::Relaxed));
    }
    *core.api.owned_cache.lock().unwrap() = Some((revs, snapshot.clone()));
    snapshot
}

fn own_playing(o: &Owned, f: &Value) -> Value {
    let name = f["name"].as_str().filter(|n| {
        let l = n.trim().to_lowercase();
        !(l.starts_with("episode") || l.starts_with("ep"))
            || !l.chars().last().is_some_and(|c| c.is_ascii_digit())
    });
    let title = if o.show {
        match name {
            Some(n) => format!("{} · {n}", f["label"].as_str().unwrap_or("")),
            None => f["label"].as_str().unwrap_or("").to_string(),
        }
    } else {
        o.card["title"].as_str().unwrap_or("").to_string()
    };
    json!({ "url": f["url"], "title": title, "subtitle": o.show.then(|| o.card["title"].clone()), "mediaKey": f["mediaKey"],
        "intro": f["intro"], "credits": f["credits"] })
}

// ---- search, details -------------------------------------------------------------------------------------------

/// Search over the merged catalogue (both kinds), so server-only titles are found too and a title
/// present in both sources is one hit, not two. Capped per kind as before.
fn search(core: &Core, ix: &Index, q: &str) -> Value {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return json!([]);
    }
    let owned_list = owned_snapshot(core);
    let mut hits: Vec<Value> = Vec::new();
    for shows in [false, true] {
        hits.extend(merged_catalogue_matching(
            ix,
            shows,
            &owned_list,
            None,
            &q,
            60,
        ));
    }
    hits.sort_by(|a, b| {
        let starts = |c: &Value| {
            !c["title"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .starts_with(&q)
        };
        (
            starts(a),
            -(a["rating"].as_f64().unwrap_or(0.0) * 100.0) as i64,
        )
            .cmp(&(
                starts(b),
                -(b["rating"].as_f64().unwrap_or(0.0) * 100.0) as i64,
            ))
    });
    // An add-on may have what no playlist has: TMDB's own finds after those.
    if core.api.addons.has(core) && q.chars().count() > 1 {
        let ask = format!("query={}&include_adult=false", crate::search::enc(&q));
        let (films, tv) = std::thread::scope(|scope| {
            let tv = scope.spawn(|| tmdb(core, "search/tv", &ask));
            (tmdb(core, "search/movie", &ask), tv.join().ok().flatten())
        });
        let mut seen: HashSet<String> = hits.iter().map(title_identity).collect();
        let rows = |v: &Option<Value>| v.as_ref().and_then(|v| v["results"].as_array().cloned()).unwrap_or_default();
        let mut more: Vec<(f64, Value)> = rows(&films).iter().map(|r| (r, false)).chain(rows(&tv).iter().map(|r| (r, true)))
            .filter_map(|(r, show)| Some((r["popularity"].as_f64().unwrap_or(0.0), listed_card(r, show)?))).collect();
        more.sort_by(|a, b| b.0.total_cmp(&a.0));
        hits.extend(more.into_iter().map(|(_, c)| c).filter(|c| seen.insert(title_identity(c))).take(30));
    }
    Value::Array(hits)
}

/// Whether the account has nothing to watch from: no playlist, add-on, Jellyfin or server of its own. None until what it
/// has is known, and for an app in no account.
fn bare(core: &Core) -> Option<bool> {
    if !core.link.in_app() || !core.link.read_once() {
        return None;
    }
    let settings = core.link.synced(|s| s.playlists.is_empty() && !s.settings.keys().any(|k| k.starts_with("jellyfinConnection")));
    Some(settings && !core.api.addons.has(core) && core.link.server_records().is_empty())
}

fn tmdb(core: &Core, path: &str, query: &str) -> Option<Value> {
    let key = core.tmdb_key();
    // Stremio's own metadata, for someone who has its add-ons.
    if key.is_empty() && core.api.addons.has(core) {
        return core.meta.cinemeta(path, query);
    }
    core.meta
        .tmdb(path, query, &key)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .filter(|v| v["success"] != json!(false))
}

/// What is asked of TMDB about a show, the same everywhere so its answer is kept once.
const SHOW_QUERY: &str = "append_to_response=aggregate_credits,images,content_ratings,recommendations,reviews,external_ids&include_image_language=en,null";

/// TMDB's details as the title page shows them (the app's `TitleMeta`, with the same requests so the cache is shared).
fn details(core: &Core, show: bool, id: i64) -> Option<Value> {
    if id <= 0 || id >= MADE_UP {
        return None;
    }
    let o = if show {
        tmdb(core, &format!("tv/{id}"), SHOW_QUERY)?
    } else {
        tmdb(core, &format!("movie/{id}"), "append_to_response=credits,images,release_dates,recommendations,reviews&include_image_language=en,null")?
    };
    let s = |v: &Value| {
        v.as_str()
            .filter(|x| !x.trim().is_empty())
            .map(String::from)
    };
    let mut logos: Vec<&Value> = o["images"]["logos"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    logos.sort_by(|a, b| {
        let en = |x: &Value| if x["iso_639_1"] == "en" { 0 } else { 1 };
        (
            en(a),
            -(a["vote_average"].as_f64().unwrap_or(0.0) * 1000.0) as i64,
        )
            .cmp(&(
                en(b),
                -(b["vote_average"].as_f64().unwrap_or(0.0) * 1000.0) as i64,
            ))
    });
    let logo = logos
        .first()
        .and_then(|l| l["file_path"].as_str())
        .map(|p| p.replace(".svg", ".png"))
        .and_then(|p| img(Some(&p), "w500"));
    let person = |p: &Value, role: Option<String>| -> Option<Value> {
        Some(
            json!({ "id": p["id"].as_i64()?, "name": p["name"].as_str()?, "role": role, "photo": img(p["profile_path"].as_str(), "w185") }),
        )
    };
    let cast: Vec<Value> = if show {
        o["aggregate_credits"]["cast"].as_array()
    } else {
        o["credits"]["cast"].as_array()
    }
    .into_iter()
    .flatten()
    .take(20)
    .filter_map(|p| {
        person(
            p,
            if show {
                s(&p["roles"][0]["character"])
            } else {
                s(&p["character"])
            },
        )
    })
    .collect();
    let crew: Vec<Value> = if show {
        o["created_by"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| person(p, Some("Created by".into())))
            .collect()
    } else {
        let mut seen = HashSet::new();
        o["credits"]["crew"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| {
                matches!(
                    c["job"].as_str(),
                    Some("Director" | "Screenplay" | "Writer")
                )
            })
            .filter(|c| seen.insert((c["id"].as_i64(), c["job"].as_str().map(String::from))))
            .take(6)
            .filter_map(|c| person(c, s(&c["job"])))
            .collect()
    };
    let reference = |e: &Value, movie: bool| -> Option<Value> {
        let title = e[if movie { "title" } else { "name" }].as_str()?;
        Some(
            json!({ "tmdb": e["id"].as_i64()?, "movie": movie, "title": title,
            "year": e[if movie { "release_date" } else { "first_air_date" }].as_str().and_then(|d| d.get(..4)).and_then(|y| y.parse::<i64>().ok()),
            "poster": img(e["poster_path"].as_str(), "w342"), "rating": e["vote_average"].as_f64().filter(|r| *r > 0.0) }),
        )
    };
    let recommendations: Vec<Value> = o["recommendations"]["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| reference(e, !show))
        .collect();
    let certification = {
        let results = if show {
            &o["content_ratings"]["results"]
        } else {
            &o["release_dates"]["results"]
        };
        let by = |c: &str| {
            results
                .as_array()
                .into_iter()
                .flatten()
                .find(|r| r["iso_3166_1"] == c)
                .and_then(|r| {
                    if show {
                        s(&r["rating"])
                    } else {
                        r["release_dates"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|d| s(&d["certification"]))
                            .next()
                    }
                })
        };
        by("AU").or_else(|| by("US")).or_else(|| by("GB"))
    };
    let avg = o["vote_average"].as_f64().unwrap_or(6.5);
    let review = o["reviews"]["results"].as_array().into_iter().flatten().filter(|r| r["content"].as_str().is_some_and(|c| c.len() > 80))
        .min_by_key(|r| (r["author_details"]["rating"].as_f64().map(|x| (x - avg).abs()).unwrap_or(5.0) * 1000.0) as i64)
        .map(|r| json!({ "author": r["author"], "text": r["content"], "rating": r["author_details"]["rating"] }));
    let (collection_name, collection) = if show {
        (None, vec![])
    } else {
        match o["belongs_to_collection"]["id"]
            .as_i64()
            .and_then(|c| tmdb(core, &format!("collection/{c}"), ""))
        {
            Some(c) => {
                let mut parts: Vec<Value> = c["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| reference(e, true))
                    .collect();
                parts.sort_by_key(|p| p["year"].as_i64().unwrap_or(9999));
                (s(&o["belongs_to_collection"]["name"]), parts)
            }
            None => (None, vec![]),
        }
    };
    let next = show
        .then(|| {
            let n = &o["next_episode_to_air"];
            let se = match (n["season_number"].as_i64(), n["episode_number"].as_i64()) {
                (Some(a), Some(b)) => Some(format!("S{a} E{b}")),
                _ => None,
            };
            [se, s(&n["air_date"])]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .filter(|x| !x.is_empty());
    let status = show
        .then(|| {
            match o["status"].as_str() {
                Some("Returning Series") => "Returning",
                Some("Ended") => "Ended",
                Some("Canceled") => "Cancelled",
                Some("In Production") => "In production",
                Some(x) => x,
                None => "",
            }
            .to_string()
        })
        .filter(|x| !x.is_empty());
    Some(json!({
        "tmdb": id, "movie": !show, "title": s(&o[if show { "name" } else { "title" }]), "logo": logo,
        "backdrop": img(o["backdrop_path"].as_str(), "w1280"), "poster": img(o["poster_path"].as_str(), "w500"),
        "year": o[if show { "first_air_date" } else { "release_date" }].as_str().and_then(|d| d.get(..4)).and_then(|y| y.parse::<i64>().ok()),
        "tagline": s(&o["tagline"]), "overview": s(&o["overview"]), "ageRating": certification,
        "runtime": if show { o["episode_run_time"][0].as_i64() } else { o["runtime"].as_i64().filter(|r| *r > 0) },
        "tmdbScore": o["vote_average"].as_f64().filter(|v| *v > 0.0), "votes": o["vote_count"], "ratedBy": o["rated_by"],
        "genres": o["genres"].as_array().into_iter().flatten().filter_map(|g| s(&g["name"])).collect::<Vec<_>>(),
        "originalLanguage": o["original_language"].as_str().filter(|x| !x.trim().is_empty()), "nsfw": o["adult"].as_bool().unwrap_or(false),
        "cast": cast, "crew": crew,
        "imdb": if show { s(&o["external_ids"]["imdb_id"]) } else { s(&o["imdb_id"]) }.filter(|i| i.starts_with("tt")),
        "collectionName": collection_name, "collection": collection, "recommendations": recommendations, "review": review,
        "status": status, "nextEpisode": next,
        "networks": o["networks"].as_array().into_iter().flatten().filter_map(|n| s(&n["name"])).collect::<Vec<_>>(),
        "seasons": o["number_of_seasons"],
        "seasonPosters": o["seasons"].as_array().into_iter().flatten().filter_map(|season| {
            Some((season["season_number"].as_i64()?.to_string(), img(season["poster_path"].as_str(), "w342")?))
        }).collect::<HashMap<_, _>>(),
    }))
}

fn season(core: &Core, id: &str, n: &str) -> Value {
    let (Ok(id), Ok(n)) = (id.parse::<i64>(), n.parse::<i64>()) else {
        return json!([]);
    };
    let Some(o) = tmdb(core, &format!("tv/{id}/season/{n}"), "") else {
        return json!([]);
    };
    Value::Array(o["episodes"].as_array().into_iter().flatten().filter_map(|e| Some(json!({ "season": n, "episode": e["episode_number"].as_i64()?,
        "name": e["name"], "overview": e["overview"].as_str().filter(|x| !x.trim().is_empty()), "still": img(e["still_path"].as_str(), "w300"),
        "airDate": e["air_date"], "runtime": e["runtime"] }))).collect())
}

/// Prefer English title-bearing landscape artwork, or provide an official logo for a plain backdrop.
fn card_artwork(core: &Core, show: bool, id: i64) -> Value {
    let kind = if show { "tv" } else { "movie" };
    let Some(images) = tmdb(
        core,
        &format!("{kind}/{id}/images"),
        "include_image_language=en,null",
    ) else {
        return json!({});
    };
    let best = |field: &str| {
        images[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|image| image["iso_639_1"] == "en")
            .max_by(|a, b| {
                a["vote_average"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .total_cmp(&b["vote_average"].as_f64().unwrap_or(0.0))
            })
    };
    let backdrop = best("backdrops").and_then(|image| img(image["file_path"].as_str(), "w780"));
    let logo = best("logos")
        .and_then(|image| image["file_path"].as_str())
        .and_then(|path| img(Some(&path.replace(".svg", ".png")), "w500"));
    json!({ "backdrop": backdrop, "logo": logo })
}

/// Resolve a visible catalogue card's IMDb identity before using the existing OMDb score cache.
fn card_scores(core: &Core, show: bool, id: i64) -> Value {
    let key_set = core.link.synced(|s| {
        s.settings
            .get("omdbKey")
            .and_then(Value::as_str)
            .is_some_and(|key| !key.trim().is_empty())
    });
    if !key_set {
        return Value::Null;
    }
    let kind = if show { "tv" } else { "movie" };
    let Some(ids) = tmdb(core, &format!("{kind}/{id}/external_ids"), "") else {
        return Value::Null;
    };
    let Some(imdb) = ids["imdb_id"].as_str() else {
        return Value::Null;
    };
    scores(core, imdb)
}

fn scores(core: &Core, imdb: &str) -> Value {
    let key = core.link.synced(|s| {
        s.settings
            .get("omdbKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    });
    let Some(o) = core
        .meta
        .omdb(imdb, &key)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    else {
        return Value::Null;
    };
    if o["Response"] == "False" {
        return Value::Null;
    }
    let na = |v: &Value| v.as_str().filter(|x| *x != "N/A").map(String::from);
    let rt = o["Ratings"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["Source"] == "Rotten Tomatoes")
        .and_then(|r| na(&r["Value"]));
    json!({ "imdb": na(&o["imdbRating"]), "imdbVotes": na(&o["imdbVotes"]), "rottenTomatoes": rt, "metacritic": na(&o["Metascore"]) })
}

// ---- the join ----------------------------------------------------------------------------------------------------

const INDEX_CACHE: &str = "index.cache";

/// The first-view endpoints: the main content page for each destination. Home/library depend on
/// the catalogue index; live depends on provider/guide files. Their last good answer is served
/// on the first ask in a launch while the live one is prepared for the client's refresh.
fn view_cache_key(parts: &[&str], query: &HashMap<String, String>) -> Option<String> {
    if !matches!(
        parts,
        ["home", "movies"] | ["home", "shows"] | ["library"] | ["live"]
    ) {
        return None;
    }
    let pairs: Vec<(&str, &str)> = query
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    Some(crate::cache::key(parts, &pairs))
}

fn logins(core: &Core) -> Vec<Login> {
    core.link.synced(|s| {
        s.playlists
            .iter()
            .filter_map(|(uid, p)| {
                let t = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                if t("kind") != "XTREAM" || p.get("enabled").and_then(Value::as_bool) == Some(false)
                {
                    return None;
                }
                Some(Login {
                    uid: uid.clone(),
                    url: t("url").trim_end_matches('/').to_string(),
                    user: t("username"),
                    pass: t("password"),
                    agent: t("userAgent"),
                    name: t("name"),
                })
            })
            .collect()
    })
}

fn finish_info(info: &mut Info) {
    info.search_title = info.title.to_lowercase();
    info.owned_key = own_key(&info.title, info.year);
}

/// Changes to any input the catalogue join reads: the playlists, the provider's cached film/series
/// lists, or the match database. Positions, images and live guide files never invalidate it.
///
/// A list enters by its content stamp (length + sha256 of its bytes, hashed by the provider as
/// it downloads), deliberately not by file mtime: the provider replaces the file on every fetch,
/// so an mtime stamp moved on refetches byte-identical to the held copy — "0 changed, 0 gone"
/// on the provider side, yet a full catalogue rebuild and image-warm burst here. The content
/// stamp is stable across such refetches and moves on any real change, including a same-length
/// swap. (This changes the fingerprint's values, so a saved index cache from the mtime scheme
/// is missed once and rebuilt at upgrade; thereafter it is stable.)
fn index_fingerprint(core: &Core, logins: &[Login]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    crate::cache::VERSION.hash(&mut h);
    for l in logins {
        (&l.uid, &l.url, &l.user, &l.pass, &l.agent, &l.name).hash(&mut h);
    }
    for l in logins {
        let source = crate::provider::source_key("XTREAM", &l.url, &l.user);
        for action in ["get_vod_streams", "get_series"] {
            action.hash(&mut h);
            match core.provider.content_stamp(&source, action) {
                Some((len, hex)) => {
                    1u8.hash(&mut h);
                    len.hash(&mut h);
                    hex.hash(&mut h);
                }
                None => 0u8.hash(&mut h),
            }
        }
    }
    core.matcher.cache_stamp().hash(&mut h);
    core.tmdb_key().is_empty().hash(&mut h);
    h.finish()
}

fn put_u32(w: &mut impl Write, n: u32) -> std::io::Result<()> {
    w.write_all(&n.to_le_bytes())
}
fn put_i64(w: &mut impl Write, n: i64) -> std::io::Result<()> {
    w.write_all(&n.to_le_bytes())
}
fn put_f64(w: &mut impl Write, n: f64) -> std::io::Result<()> {
    w.write_all(&n.to_le_bytes())
}
fn put_str(w: &mut impl Write, s: &str) -> std::io::Result<()> {
    put_u32(w, s.len() as u32)?;
    w.write_all(s.as_bytes())
}
fn put_opt_str(w: &mut impl Write, s: &Option<String>) -> std::io::Result<()> {
    match s {
        Some(s) => {
            w.write_all(&[1])?;
            put_str(w, s)
        }
        None => w.write_all(&[0]),
    }
}
fn put_opt_i64(w: &mut impl Write, n: Option<i64>) -> std::io::Result<()> {
    match n {
        Some(n) => {
            w.write_all(&[1])?;
            put_i64(w, n)
        }
        None => w.write_all(&[0]),
    }
}
fn put_opt_f64(w: &mut impl Write, n: Option<f64>) -> std::io::Result<()> {
    match n {
        Some(n) => {
            w.write_all(&[1])?;
            put_f64(w, n)
        }
        None => w.write_all(&[0]),
    }
}
fn get_u32(r: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn get_u8(r: &mut impl Read) -> std::io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}
fn get_i64(r: &mut impl Read) -> std::io::Result<i64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(i64::from_le_bytes(b))
}
fn get_f64(r: &mut impl Read) -> std::io::Result<f64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(f64::from_le_bytes(b))
}
fn get_len(r: &mut impl Read, max: u32) -> std::io::Result<usize> {
    let n = get_u32(r)?;
    if n > max {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "index cache value too large",
        ));
    }
    Ok(n as usize)
}
/// Room to reserve for a collection whose count `n` came from the cache file: at most `n`, at
/// most what a file of `file_bytes` could contain (every entry takes at least `min_entry` bytes
/// on disk in a well-formed cache), and at most `max_reserve`. A cache this code wrote always
/// satisfies the middle bound, so it loads with no growth copies; a truncated/corrupt count
/// reserves at most the cap and then fails the read as before, instead of forcing a huge
/// allocation up front. Past the cap a collection simply grows as it did before.
fn cache_capacity(n: usize, file_bytes: usize, min_entry: usize, max_reserve: usize) -> usize {
    n.min(file_bytes / min_entry.max(1)).min(max_reserve)
}
fn get_str(r: &mut impl Read) -> std::io::Result<String> {
    let n = get_len(r, 64 << 20)?;
    let mut b = vec![0u8; n];
    r.read_exact(&mut b)?;
    String::from_utf8(b).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "index cache text is not UTF-8",
        )
    })
}
fn get_opt_str(r: &mut impl Read) -> std::io::Result<Option<String>> {
    Ok(if get_u8(r)? != 0 {
        Some(get_str(r)?)
    } else {
        None
    })
}
fn get_opt_i64(r: &mut impl Read) -> std::io::Result<Option<i64>> {
    Ok(if get_u8(r)? != 0 {
        Some(get_i64(r)?)
    } else {
        None
    })
}
fn get_opt_f64(r: &mut impl Read) -> std::io::Result<Option<f64>> {
    Ok(if get_u8(r)? != 0 {
        Some(get_f64(r)?)
    } else {
        None
    })
}
fn get_i64_vec(r: &mut impl Read, file_bytes: usize) -> std::io::Result<Vec<i64>> {
    let n = get_len(r, 10_000_000)?;
    // Each entry is 8 bytes on disk and 8 in memory, so the file-bound reserve never
    // exceeds the file size; shrink_to_fit re-exacts the vector if a cap ever bites.
    let mut v = Vec::with_capacity(cache_capacity(n, file_bytes, 8, 1 << 20));
    for _ in 0..n {
        v.push(get_i64(r)?);
    }
    v.shrink_to_fit();
    Ok(v)
}

fn put_info(w: &mut impl Write, i: &Info) -> std::io::Result<()> {
    put_i64(w, i.tmdb)?;
    put_str(w, &i.title)?;
    put_opt_i64(w, i.year)?;
    put_opt_str(w, &i.poster)?;
    put_opt_str(w, &i.backdrop)?;
    put_opt_str(w, &i.overview)?;
    put_u32(w, i.genres.len() as u32)?;
    for g in &i.genres {
        put_str(w, g)?;
    }
    put_opt_f64(w, i.rating)?;
    put_opt_str(w, &i.network)?;
    put_opt_str(w, &i.network_logo)?;
    put_opt_str(w, &i.status)?;
    put_opt_str(w, &i.original_language)?;
    w.write_all(&[u8::from(i.nsfw)])
}
fn get_info(r: &mut impl Read) -> std::io::Result<Info> {
    let tmdb = get_i64(r)?;
    let title = get_str(r)?;
    let year = get_opt_i64(r)?;
    let poster = get_opt_str(r)?;
    let backdrop = get_opt_str(r)?;
    let overview = get_opt_str(r)?;
    let n = get_len(r, 1_000_000)?;
    // Genre lists are a handful long; cap the reserve so a corrupt count cannot force a
    // large allocation before the first missing string fails the read. A longer list
    // grows, and shrink_to_fit below makes the result exact again.
    let mut genres = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        genres.push(get_str(r)?);
    }
    genres.shrink_to_fit();
    let rating = get_opt_f64(r)?;
    let network = get_opt_str(r)?;
    let network_logo = get_opt_str(r)?;
    let status = get_opt_str(r)?;
    let original_language = get_opt_str(r)?;
    let nsfw = get_u8(r)? != 0;
    let mut info = Info {
        tmdb,
        title,
        year,
        poster,
        backdrop,
        overview,
        genres,
        rating,
        network,
        network_logo,
        status,
        original_language,
        nsfw,
        ..Default::default()
    };
    finish_info(&mut info);
    Ok(info)
}

fn save_index_cache(path: &Path, fingerprint: u64, ix: &Index) -> std::io::Result<()> {
    crate::cache::atomic_write_with(path, |w| {
        w.write_all(b"JASKIX\x00\x01")?;
        put_u32(w, crate::cache::VERSION)?;
        put_i64(w, fingerprint as i64)?;
        for map in [&ix.movies, &ix.tv] {
            put_u32(w, map.len() as u32)?;
            for (id, info) in map {
                put_i64(w, *id)?;
                put_info(w, info)?;
            }
        }
        put_u32(w, ix.films.len() as u32)?;
        for (id, copies) in &ix.films {
            put_i64(w, *id)?;
            put_u32(w, copies.len() as u32)?;
            for c in copies {
                put_u32(w, c.login as u32)?;
                put_str(w, &c.stream)?;
                put_str(w, &c.ext)?;
                put_i64(w, c.quality as i64)?;
                put_i64(w, c.added)?;
                put_str(w, &c.name)?;
            }
        }
        put_u32(w, ix.shows.len() as u32)?;
        for (id, copies) in &ix.shows {
            put_i64(w, *id)?;
            put_u32(w, copies.len() as u32)?;
            for c in copies {
                put_u32(w, c.login as u32)?;
                put_str(w, &c.series)?;
                put_i64(w, c.quality as i64)?;
                put_i64(w, c.added)?;
            }
        }
        put_u32(w, ix.by_series.len() as u32)?;
        for ((login, series), (tmdb, name, cover)) in &ix.by_series {
            put_u32(w, *login as u32)?;
            put_str(w, series)?;
            put_opt_i64(w, *tmdb)?;
            put_str(w, name)?;
            put_opt_str(w, cover)?;
        }
        for order in [&ix.movie_order, &ix.show_order] {
            put_u32(w, order.len() as u32)?;
            for id in order {
                put_i64(w, *id)?;
            }
        }
        Ok(())
    })
}

fn load_index_cache(path: &Path, fingerprint: u64, logins: &[Login]) -> Option<Index> {
    let file = std::fs::File::open(path).ok()?;
    // Bounds the reserves below (see cache_capacity); 0 if the metadata lookup fails,
    // which just disables preallocation and loads by growing, as before.
    let file_bytes = file.metadata().map(|m| m.len() as usize).unwrap_or(0);
    // The cache is read in many small pieces (one per field); a 1 MiB buffer keeps
    // that to a handful of reads instead of a syscall-sized copy per piece.
    let mut r = BufReader::with_capacity(1 << 20, file);
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic).ok()?;
    if &magic != b"JASKIX\x00\x01"
        || get_u32(&mut r).ok()? != crate::cache::VERSION
        || get_i64(&mut r).ok()? != fingerprint as i64
    {
        return None;
    }
    let logins = logins.to_vec();
    // Minimum on-disk entry sizes in this format: an Info entry 34 bytes, a films/shows
    // entry header 12 (plus at least 32/24 bytes per copy), a by_series entry 14, an
    // order entry 8. Reserves are capped by slot size (Info/by_series entries are large,
    // the Vec-valued maps are small).
    let movie_count = get_len(&mut r, 10_000_000).ok()?;
    let mut movies = HashMap::with_capacity(cache_capacity(movie_count, file_bytes, 34, 1 << 16));
    for _ in 0..movie_count {
        let id = get_i64(&mut r).ok()?;
        movies.insert(id, get_info(&mut r).ok()?);
    }
    let tv_count = get_len(&mut r, 10_000_000).ok()?;
    let mut tv = HashMap::with_capacity(cache_capacity(tv_count, file_bytes, 34, 1 << 16));
    for _ in 0..tv_count {
        let id = get_i64(&mut r).ok()?;
        tv.insert(id, get_info(&mut r).ok()?);
    }
    let film_count = get_len(&mut r, 10_000_000).ok()?;
    let mut films: HashMap<i64, Vec<FilmCopy>> =
        HashMap::with_capacity(cache_capacity(film_count, file_bytes, 12, 1 << 18));
    for _ in 0..film_count {
        let id = get_i64(&mut r).ok()?;
        let copy_count = get_len(&mut r, 1_000_000).ok()?;
        let mut copies = Vec::with_capacity(cache_capacity(copy_count, file_bytes, 32, 1 << 12));
        for _ in 0..copy_count {
            copies.push(FilmCopy {
                login: get_len(&mut r, 1_000_000).ok()?,
                stream: get_str(&mut r).ok()?,
                ext: get_str(&mut r).ok()?,
                quality: get_i64(&mut r).ok()? as i32,
                added: get_i64(&mut r).ok()?,
                name: get_str(&mut r).ok()?,
            });
        }
        copies.shrink_to_fit();
        films.insert(id, copies);
    }
    let show_count = get_len(&mut r, 10_000_000).ok()?;
    let mut shows: HashMap<i64, Vec<ShowCopy>> =
        HashMap::with_capacity(cache_capacity(show_count, file_bytes, 12, 1 << 18));
    for _ in 0..show_count {
        let id = get_i64(&mut r).ok()?;
        let copy_count = get_len(&mut r, 1_000_000).ok()?;
        let mut copies = Vec::with_capacity(cache_capacity(copy_count, file_bytes, 24, 1 << 12));
        for _ in 0..copy_count {
            copies.push(ShowCopy {
                login: get_len(&mut r, 1_000_000).ok()?,
                series: get_str(&mut r).ok()?,
                quality: get_i64(&mut r).ok()? as i32,
                added: get_i64(&mut r).ok()?,
            });
        }
        copies.shrink_to_fit();
        shows.insert(id, copies);
    }
    let by_series_count = get_len(&mut r, 10_000_000).ok()?;
    let mut by_series =
        HashMap::with_capacity(cache_capacity(by_series_count, file_bytes, 14, 1 << 16));
    for _ in 0..by_series_count {
        let login = get_len(&mut r, 1_000_000).ok()?;
        let series = get_str(&mut r).ok()?;
        let tmdb = get_opt_i64(&mut r).ok()?;
        let name = get_str(&mut r).ok()?;
        let cover = get_opt_str(&mut r).ok()?;
        by_series.insert((login, series), (tmdb, name, cover));
    }
    let movie_order = get_i64_vec(&mut r, file_bytes).ok()?;
    let show_order = get_i64_vec(&mut r, file_bytes).ok()?;
    // One by_stream entry per film copy already loaded above, so this count is exact and
    // needs no bound: it is derived from in-memory data, not from a header field.
    let by_stream_count: usize = films.values().map(|copies| copies.len()).sum();
    let mut by_stream = HashMap::with_capacity(by_stream_count);
    for (&tmdb, copies) in &films {
        for c in copies {
            by_stream.insert((c.login, c.stream.clone()), tmdb);
        }
    }
    Some(Index {
        fingerprint,
        logins,
        films,
        shows,
        movies,
        tv,
        by_stream,
        by_series,
        movie_order,
        show_order,
    })
}

/// Exact-capacity compaction for a freshly built index, applied in `rebuild` before publish:
/// `build` grows every map/vec from empty, so capacities can overshoot the lengths by up to
/// twofold. Content and ordering are unchanged (`movie_order`/`show_order` hold the sorted
/// catalogue); the cached-load path is already exact and is not compacted again.
fn compact_fresh_index(ix: &mut Index) {
    fn opt(s: &mut Option<String>) {
        if let Some(s) = s {
            s.shrink_to_fit();
        }
    }
    fn info(i: &mut Info) {
        i.title.shrink_to_fit();
        opt(&mut i.poster);
        opt(&mut i.backdrop);
        opt(&mut i.overview);
        for g in i.genres.iter_mut() {
            g.shrink_to_fit();
        }
        i.genres.shrink_to_fit();
        opt(&mut i.network);
        opt(&mut i.network_logo);
        opt(&mut i.status);
        opt(&mut i.original_language);
        i.search_title.shrink_to_fit();
        i.owned_key.shrink_to_fit();
    }
    ix.logins.shrink_to_fit();
    for l in &mut ix.logins {
        l.uid.shrink_to_fit();
        l.url.shrink_to_fit();
        l.user.shrink_to_fit();
        l.pass.shrink_to_fit();
        l.agent.shrink_to_fit();
        l.name.shrink_to_fit();
    }
    ix.films.shrink_to_fit();
    for copies in ix.films.values_mut() {
        for c in copies.iter_mut() {
            c.stream.shrink_to_fit();
            c.ext.shrink_to_fit();
            c.name.shrink_to_fit();
        }
        copies.shrink_to_fit();
    }
    ix.shows.shrink_to_fit();
    for copies in ix.shows.values_mut() {
        for c in copies.iter_mut() {
            c.series.shrink_to_fit();
        }
        copies.shrink_to_fit();
    }
    ix.movies.shrink_to_fit();
    for i in ix.movies.values_mut() {
        info(i);
    }
    ix.tv.shrink_to_fit();
    for i in ix.tv.values_mut() {
        info(i);
    }
    ix.by_stream.shrink_to_fit();
    ix.by_series.shrink_to_fit();
    for value in ix.by_series.values_mut() {
        value.1.shrink_to_fit();
        opt(&mut value.2);
    }
    ix.movie_order.shrink_to_fit();
    ix.show_order.shrink_to_fit();
}

/// Adds what a playlist has that nothing has identified, as the playlist describes it.
fn in_its_own_words(core: &Core, source: &str, login: usize, ix: &mut Index) {
    let rows = |action: &str| {
        core.provider.file(source, action).and_then(|p| std::fs::File::open(p).ok())
            .and_then(|f| serde_json::from_reader::<_, Vec<Words>>(std::io::BufReader::with_capacity(1 << 20, f)).ok()).unwrap_or_default()
    };
    for r in rows("get_vod_streams") {
        let stream = text(&r.stream_id);
        if stream.is_empty() || ix.by_stream.contains_key(&(login, stream.clone())) {
            continue;
        }
        let Some(info) = r.info(false) else { continue };
        let (id, name) = (info.tmdb, text(&r.name));
        ix.movies.entry(id).or_insert(info);
        ix.by_stream.insert((login, stream.clone()), id);
        let ext = Some(text(&r.container_extension)).filter(|e| !e.is_empty()).unwrap_or_else(|| "mp4".into());
        ix.films.entry(id).or_default().push(FilmCopy { login, stream, ext, quality: quality(&name), added: num(&r.added), name });
    }
    for r in rows("get_series") {
        let series = text(&r.series_id);
        let at = (login, series.clone());
        if series.is_empty() || ix.by_series.get(&at).is_some_and(|s| s.0.is_some()) {
            continue;
        }
        let Some(info) = r.info(true) else { continue };
        let (id, name) = (info.tmdb, text(&r.name));
        ix.by_series.insert(at, (Some(id), name.clone(), info.poster.clone()));
        ix.tv.entry(id).or_insert(info);
        ix.shows.entry(id).or_default().push(ShowCopy { login, series, quality: quality(&name), added: num(&r.last_modified) });
    }
}

fn build(core: &Core, logins: Vec<Login>, fingerprint: u64) -> Index {
    let mut ix = Index {
        fingerprint,
        logins: vec![],
        films: HashMap::new(),
        shows: HashMap::new(),
        movies: HashMap::new(),
        tv: HashMap::new(),
        by_stream: HashMap::new(),
        by_series: HashMap::new(),
        movie_order: vec![],
        show_order: vec![],
    };
    let split = |g: Option<String>| {
        g.map(|g| {
            g.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default()
    };
    core.matcher.with_db(|db| {
        if let Ok(mut st) = db.prepare("SELECT tmdbId, title, year, posterUrl, backdropUrl, synopsis, genres, rating, originalLanguage FROM canonical_movies") {
            let rows = st.query_map([], |r| Ok(Info { tmdb: r.get(0)?, title: r.get(1)?, year: r.get(2)?, poster: r.get(3)?, backdrop: r.get(4)?,
                overview: r.get(5)?, genres: split(r.get(6)?), rating: r.get(7)?, original_language: r.get(8)?, ..Default::default() }));
            if let Ok(rows) = rows { for i in rows.flatten() { ix.movies.insert(i.tmdb, i); } }
        }
        if let Ok(mut st) = db.prepare("SELECT tmdbId, title, year, posterUrl, backdropUrl, synopsis, genres, rating, network, networkLogo, status, originalLanguage FROM canonical_shows WHERE validated = 1 AND title IS NOT NULL") {
            let rows = st.query_map([], |r| {
                let status: Option<String> = r.get(10)?;
                Ok(Info { tmdb: r.get(0)?, title: r.get(1)?, year: r.get(2)?, poster: r.get(3)?, backdrop: r.get(4)?, overview: r.get(5)?,
                    genres: split(r.get(6)?), rating: r.get(7)?, network: r.get(8)?, network_logo: r.get(9)?,
                    status: status.map(|s| match s.as_str() { "Ended" => "Ended", "Canceled" => "Cancelled", _ => "Running" }.to_string()),
                    original_language: r.get(11)?, ..Default::default() })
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
        if let Some(rows) = core
            .provider
            .file(&source, "get_vod_streams")
            .and_then(|p| std::fs::File::open(p).ok())
            .and_then(|f| {
                serde_json::from_reader::<_, Vec<VodRow>>(std::io::BufReader::with_capacity(
                    1 << 20,
                    f,
                ))
                .ok()
            })
        {
            for r in rows {
                let stream = text(&r.stream_id);
                let Some(&tmdb) = matches.get(&stream) else {
                    continue;
                };
                if !ix.movies.contains_key(&tmdb) {
                    continue;
                }
                let ext = Some(text(&r.container_extension))
                    .filter(|e| !e.is_empty())
                    .unwrap_or_else(|| "mp4".into());
                ix.by_stream.insert((n, stream.clone()), tmdb);
                let name = text(&r.name);
                ix.films.entry(tmdb).or_default().push(FilmCopy {
                    login: n,
                    stream,
                    ext,
                    quality: quality(&name),
                    added: num(&r.added),
                    name,
                });
            }
        }
        if let Some(rows) = core
            .provider
            .file(&source, "get_series")
            .and_then(|p| std::fs::File::open(p).ok())
            .and_then(|f| {
                serde_json::from_reader::<_, Vec<SeriesRow>>(std::io::BufReader::with_capacity(
                    1 << 20,
                    f,
                ))
                .ok()
            })
        {
            for r in rows {
                let series = text(&r.series_id);
                let name = text(&r.name);
                let tmdb = num(&r.tmdb);
                let known = (tmdb > 0 && ix.tv.contains_key(&tmdb)).then_some(tmdb);
                ix.by_series.insert(
                    (n, series.clone()),
                    (
                        known,
                        name.clone(),
                        Some(text(&r.cover)).filter(|c| c.starts_with("http")),
                    ),
                );
                if let Some(t) = known {
                    ix.shows.entry(t).or_default().push(ShowCopy {
                        login: n,
                        series,
                        quality: quality(&name),
                        added: num(&r.last_modified),
                    });
                }
            }
        }
        // With no TMDB key, or until its first matches are in, a title is what the playlist says it is.
        if core.tmdb_key().is_empty() || matches.is_empty() {
            in_its_own_words(core, &source, n, &mut ix);
        }
    }
    ix.logins = logins;
    let mut m: Vec<i64> = ix.films.keys().copied().collect();
    for id in &m {
        let info = ix.movies.get_mut(id).unwrap();
        finish_info(info);
    }
    m.sort_by(|a, b| {
        ix.movies[a]
            .search_title
            .cmp(&ix.movies[b].search_title)
            .then(a.cmp(b))
    });
    let mut s: Vec<i64> = ix.shows.keys().copied().collect();
    for id in &s {
        let info = ix.tv.get_mut(id).unwrap();
        finish_info(info);
    }
    s.sort_by(|a, b| {
        ix.tv[a]
            .search_title
            .cmp(&ix.tv[b].search_title)
            .then(a.cmp(b))
    });
    ix.movie_order = m;
    ix.show_order = s;
    ix
}

#[cfg(test)]
mod browse_tests {
    use super::*;

    #[test]
    fn a_playlist_describes_its_own_titles() {
        for (raw, title, year) in [("EN - Saipan  (2025)", "Saipan", Some(2025)), ("EN - Get Smart (1965) (US)", "Get Smart", Some(1965)), ("Plain", "Plain", None), ("4K-SC - A Film (2024)", "A Film", Some(2024)), ("DOC-S - Emily - A Life", "Emily - A Life", None), ("Alien - Romulus", "Alien - Romulus", None), ("(500) Days of Summer (2009)", "(500) Days of Summer", Some(2009))] {
            assert_eq!(name_and_year(raw), (title.to_string(), year), "{raw}");
        }
        let words = |v: Value| serde_json::from_value::<Words>(v).unwrap();
        let film = words(json!({ "name": "EN - Saipan (2025)", "stream_id": 5, "tmdb": "77", "stream_icon": "https://i.example/p.jpg", "rating": "7", "is_adult": 0 })).info(false).unwrap();
        assert_eq!((film.tmdb, film.title.as_str(), film.poster.as_deref(), film.rating, film.nsfw), (77, "Saipan", Some("https://i.example/p.jpg"), Some(7.0), false));
        let show = json!({ "name": "A Show (2020)", "series_id": 9, "cover": "https://i.example/c.jpg", "backdrop_path": ["https://i.example/b.jpg"], "plot": "Things happen.", "genre": "Drama, Crime", "tmdb": "" });
        let (one, two) = (words(show.clone()).info(true).unwrap(), words(show).info(true).unwrap());
        assert!(one.tmdb >= MADE_UP && one.tmdb == two.tmdb && one.tmdb < 1 << 53, "the same id each time, and one a browser can hold");
        assert_eq!((one.backdrop.as_deref(), one.genres.len(), one.overview.as_deref()), (Some("https://i.example/b.jpg"), 2, Some("Things happen.")));
        assert!(words(json!({ "name": null })).info(false).is_none());
        assert!(words(json!({ "name": "XXX - Something" })).info(false).unwrap().nsfw);
    }

    fn login(uid: &str) -> Login {
        Login {
            uid: uid.into(),
            url: String::new(),
            user: String::new(),
            pass: String::new(),
            agent: String::new(),
            name: uid.into(),
        }
    }

    fn info(tmdb: i64, title: &str, year: i64) -> Info {
        Info {
            tmdb,
            title: title.into(),
            year: Some(year),
            search_title: title.to_lowercase(),
            owned_key: own_key(title, Some(year)),
            ..Default::default()
        }
    }

    fn owned_item(title: &str, year: i64, tmdb: Option<i64>, added: i64) -> Owned {
        Owned {
            card: json!({ "key": format!("own-{title}"), "title": title, "poster": null, "backdrop": null, "year": year, "show": false, "added": added }),
            show: false,
            tmdb,
            own_key: own_key(title, Some(year)),
            title_lower: title.to_lowercase(),
            files: vec![],
        }
    }

    fn fixture() -> (Index, Vec<Owned>) {
        let mut ix = Index {
            fingerprint: 0,
            logins: vec![login("pl-a"), login("pl-b")],
            films: HashMap::new(),
            shows: HashMap::new(),
            movies: HashMap::new(),
            tv: HashMap::new(),
            by_stream: HashMap::new(),
            by_series: HashMap::new(),
            movie_order: vec![1, 2, 3],
            show_order: vec![],
        };
        ix.movies.insert(1, info(1, "Alpha", 2001));
        ix.movies.insert(2, info(2, "Beta", 2002));
        ix.movies.insert(3, info(3, "Gamma", 2003));
        ix.films.insert(
            1,
            vec![FilmCopy {
                login: 0,
                stream: "s1".into(),
                ext: "mkv".into(),
                quality: 300,
                added: 100,
                name: String::new(),
            }],
        );
        ix.films.insert(
            2,
            vec![
                FilmCopy {
                    login: 0,
                    stream: "s2".into(),
                    ext: "mkv".into(),
                    quality: 300,
                    added: 200,
                    name: String::new(),
                },
                FilmCopy {
                    login: 1,
                    stream: "s2b".into(),
                    ext: "mkv".into(),
                    quality: 400,
                    added: 300,
                    name: String::new(),
                },
            ],
        );
        ix.films.insert(
            3,
            vec![FilmCopy {
                login: 1,
                stream: "s3".into(),
                ext: "mkv".into(),
                quality: 300,
                added: 50,
                name: String::new(),
            }],
        );
        let owned_list = vec![
            owned_item("Alpha", 2001, Some(1), 999), // same TMDB as provider film 1
            owned_item("Beta", 2002, None, 888),     // matches film 2 by title+year only
            owned_item("Delta", 2004, None, 777),    // server-only
        ];
        (ix, owned_list)
    }

    /// The home server's answer is shown on a device that just signed in, but not what only the server can play.
    #[test]
    fn a_lent_answer_leaves_out_the_servers_own_files() {
        let row = |key: &str, plays: &str| json!({"key": key, "play": {"mediaKey": plays}});
        let library = super::lent(json!({"watching": [row("ep|a|1/2", "ep|a|1/2"), row("own:1", "own:1"), row("ep|a|1/3", "own:2")], "owned": [1, 2], "watchlist": [3]}));
        assert_eq!(library, json!({"watching": [row("ep|a|1/2", "ep|a|1/2")], "owned": [], "watchlist": [3]}));
        let title = super::lent(json!({"episodes": [{"mediaKey": "own:1"}, {"mediaKey": "ep|a|1/2"}], "own": [1], "continuation": row("x", "own:1")}));
        assert_eq!(title, json!({"episodes": [{"mediaKey": "ep|a|1/2"}], "own": [], "continuation": null}));
        assert_eq!(super::lent(json!([row("own:1", "own:1")])), json!([]));
    }

    #[test]
    fn merged_dedupes_by_tmdb_and_title_key() {
        let (ix, owned_list) = fixture();
        let all = merged_catalogue(&ix, false, &owned_list, None);
        assert_eq!(
            all.len(),
            4,
            "3 provider + 1 server-only, no duplicates: {all:?}"
        );
        let by_title = |t: &str| all.iter().find(|c| c["title"] == t).unwrap().clone();
        assert_eq!(by_title("Alpha")["owned"], true);
        assert_eq!(by_title("Alpha")["playlists"], true);
        assert_eq!(
            by_title("Alpha")["added"],
            100,
            "provider copy added, not the owned file's"
        );
        assert_eq!(by_title("Beta")["owned"], true, "title+year fallback match");
        assert_eq!(
            by_title("Beta")["quality"],
            400,
            "best copy across playlists"
        );
        assert_eq!(by_title("Delta")["owned"], true);
        assert_eq!(by_title("Delta")["playlists"], false);
    }

    #[test]
    fn playlist_filter_restricts_copies() {
        let (ix, owned_list) = fixture();
        let only_b = merged_catalogue(&ix, false, &owned_list, Some("pl-b"));
        let titles: Vec<&str> = only_b
            .iter()
            .map(|c| c["title"].as_str().unwrap())
            .collect();
        assert!(
            titles.contains(&"Beta") && titles.contains(&"Gamma"),
            "{titles:?}"
        );
        let alpha = only_b.iter().find(|c| c["title"] == "Alpha").unwrap();
        assert_eq!(
            alpha["playlists"], false,
            "excluded playlist copy leaves the owned card server-only"
        );
        assert_eq!(alpha["owned"], true);
        assert_eq!(
            only_b.iter().find(|c| c["title"] == "Beta").unwrap()["quality"],
            400
        );
    }

    #[test]
    fn page_scopes_searches_sorts_and_paginates() {
        let (ix, owned_list) = fixture();
        let page = |scope: &str, q: &str, genre: &str, sort: &str, offset: usize, limit: usize| {
            let entries = catalogue_entries(&ix, false, &owned_list, None, "", usize::MAX);
            browse_entries(
                entries,
                scope,
                q,
                genre,
                sort,
                offset,
                limit,
                false,
                &owned_list,
            )
        };
        let server = page("server", "", "", "title", 0, 200);
        assert_eq!(server["total"], 3);
        let found = page("all", "amm", "", "title", 0, 200);
        assert_eq!(found["total"], 1);
        assert_eq!(found["items"][0]["title"], "Gamma");
        let recent = page("all", "", "", "recent", 0, 2);
        assert_eq!(recent["total"], 4);
        assert_eq!(recent["items"].as_array().unwrap().len(), 2);
        assert_eq!(
            recent["items"][0]["title"], "Delta",
            "server item keeps its own added"
        );
        let second = page("all", "", "", "title", 3, 200);
        assert_eq!(second["items"][0]["title"], "Gamma");
    }

    fn media_file(
        id: &str,
        kind: &str,
        tmdb: Option<i64>,
        guess_title: &str,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> crate::media::MediaFile {
        crate::media::MediaFile {
            id: id.into(),
            kind: kind.into(),
            tmdb,
            guess_title: guess_title.into(),
            season,
            episode,
            ..Default::default()
        }
    }

    #[test]
    fn grouping_matches_linear_search_and_keeps_order() {
        let files = vec![
            media_file("a", "episode", Some(10), "Show Ten", Some(1), Some(2)),
            media_file("b", "movie", Some(20), "Film Twenty", None, None),
            media_file("c", "episode", Some(10), "Show Ten", Some(1), Some(1)),
            media_file("d", "episode", None, "My Show", Some(2), Some(1)),
            media_file("e", "movie", None, "Unmatched", None, None),
        ];
        let groups = group_owned_files(&files);
        let got: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(k, g)| (k.as_str(), g.iter().map(|f| f.id.as_str()).collect()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("show:10", vec!["a", "c"]),
                ("own:20", vec!["b"]),
                ("show:my show", vec!["d"]),
                ("own:e", vec!["e"]),
            ]
        );
        // The previous linear-search grouping, for equivalence.
        let mut naive: Vec<(String, Vec<String>)> = Vec::new();
        for f in &files {
            let key = if f.kind == "episode" {
                format!(
                    "show:{}",
                    f.tmdb
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| f.guess_title.to_lowercase())
                )
            } else {
                format!(
                    "own:{}",
                    f.tmdb
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| f.id.clone())
                )
            };
            match naive.iter_mut().find(|(k, _)| *k == key) {
                Some((_, g)) => g.push(f.id.clone()),
                None => naive.push((key, vec![f.id.clone()])),
            }
        }
        let naive: Vec<(&str, Vec<&str>)> = naive
            .iter()
            .map(|(k, g)| (k.as_str(), g.iter().map(String::as_str).collect()))
            .collect();
        assert_eq!(got, naive);
    }

    #[test]
    fn fingerprint_tracks_every_owned_input() {
        let files = vec![media_file(
            "a",
            "episode",
            Some(10),
            "Show Ten",
            Some(1),
            Some(1),
        )];
        let probes: HashMap<String, Value> = HashMap::new();
        let base = owned_fingerprint(&files, &probes);
        assert_eq!(base, owned_fingerprint(&files, &probes));
        let mut changed = files.clone();
        changed[0].ep_title = Some("Retitled".into());
        assert_ne!(
            base,
            owned_fingerprint(&changed, &probes),
            "episode metadata the snapshot shows must invalidate it"
        );
        let mut probes2 = HashMap::new();
        probes2.insert(
            "own:a".to_string(),
            json!({ "width": 3840, "height": 2160 }),
        );
        assert_ne!(
            base,
            owned_fingerprint(&files, &probes2),
            "a probed resolution changes card quality"
        );
    }

    #[test]
    fn media_file_equality_covers_fields_and_empty_visibility() {
        let a = media_file("a", "episode", Some(10), "Show Ten", Some(1), Some(1));
        let mut b = a.clone();
        assert!(same_media_files(
            std::slice::from_ref(&a),
            std::slice::from_ref(&b)
        ));
        let mutations: [fn(&mut crate::media::MediaFile); 32] = [
            |f| f.id.push_str("x"),
            |f| f.path.push_str(".mkv"),
            |f| f.size += 1,
            |f| f.video_width = Some(3840),
            |f| f.video_height = Some(2160),
            |f| f.kind = "movie".into(),
            |f| f.guess_title.push('!'),
            |f| f.guess_year = Some(1999),
            |f| f.alt_title = "Alt".into(),
            |f| f.season = Some(2),
            |f| f.episode = Some(2),
            |f| f.tmdb = Some(11),
            |f| f.title = Some("Changed".into()),
            |f| f.year = Some(2000),
            |f| f.poster = Some("/p.jpg".into()),
            |f| f.backdrop = Some("/b.jpg".into()),
            |f| f.overview = Some("Plot".into()),
            |f| f.manual = true,
            |f| f.added += 1,
            |f| f.genres.push("Drama".into()),
            |f| f.rating = Some(8.0),
            |f| f.ep_title = Some("Pilot".into()),
            |f| f.still = Some("/s.jpg".into()),
            |f| f.ep_overview = Some("Episode plot".into()),
            |f| f.details = true,
            |f| f.original_language = Some("ja".into()),
            |f| f.nsfw = true,
            |f| f.meta_version += 1,
            |f| f.intro = Some([1.0, 5.5]),
            |f| f.credits = Some([40.0, 45.0]),
            |f| f.duration = Some(42.0),
            |f| f.skips += 1,
        ];
        for mutate in mutations {
            let mut changed = a.clone();
            mutate(&mut changed);
            assert!(
                !same_media_files(std::slice::from_ref(&a), std::slice::from_ref(&changed)),
                "every MediaFile field matters"
            );
        }
        b.rating = Some(0.0);
        let mut neg_zero = a.clone();
        neg_zero.rating = Some(-0.0);
        assert!(
            !same_media_files(std::slice::from_ref(&b), std::slice::from_ref(&neg_zero)),
            "bitwise float comparison"
        );
        let empty: [crate::media::MediaFile; 0] = [];
        assert!(owned_files_changed(None, std::slice::from_ref(&a)));
        assert!(!owned_files_changed(None, &empty));
        assert!(owned_files_changed(Some(&empty), std::slice::from_ref(&a)));
        assert!(!owned_files_changed(Some(&empty), &empty));
    }
}

#[cfg(test)]
mod owned_index_tests {
    use super::*;

    fn owned(title: &str, show: bool, tmdb: Option<i64>, files: &[&str]) -> Owned {
        Owned {
            card: json!({ "title": title, "show": show, "tmdb": tmdb }),
            show,
            tmdb,
            own_key: title.to_lowercase(),
            title_lower: title.to_lowercase(),
            files: files.iter().map(|id| json!({ "id": id })).collect(),
        }
    }

    #[test]
    fn owned_index_matches_linear_lookup_and_preserves_order() {
        let mine = vec![
            owned("Film", false, Some(1), &["film-1"]),
            owned("Show A", true, Some(10), &["a-1", "a-2"]),
            owned("Show B", true, Some(20), &["b-1"]),
            owned("Show A duplicate", true, Some(10), &["a-3"]),
            owned("Film duplicate id", false, None, &["film-1"]),
        ];
        let index = OwnedIndex::new(&mine);
        // Every file matches the old nested find_map/position scan, first occurrence wins.
        let naive_file = |id: &str| {
            mine.iter().enumerate().find_map(|(oi, o)| {
                let fi = o.files.iter().position(|f| f["id"].as_str() == Some(id))?;
                Some((oi, fi))
            })
        };
        for id in ["film-1", "a-1", "a-2", "a-3", "b-1", "missing"] {
            assert_eq!(index.file(id), naive_file(id), "{id}");
        }
        assert_eq!(index.file("film-1"), Some((0, 0)));
        assert_eq!(index.file("a-2"), Some((1, 1)));
        // Show lookup matches filter(o.show && o.tmdb == Some(id)) in snapshot order.
        let naive_shows = |tmdb: i64| {
            mine.iter()
                .enumerate()
                .filter_map(|(oi, o)| (o.show && o.tmdb == Some(tmdb)).then_some(oi))
                .collect::<Vec<_>>()
        };
        assert_eq!(index.show_titles(10), naive_shows(10));
        assert_eq!(index.show_titles(10), &[1, 3]);
        assert_eq!(index.show_titles(20), &[2]);
        assert_eq!(index.show_titles(99), &[] as &[usize]);
        assert_eq!(
            index.show_titles(1),
            &[] as &[usize],
            "movies are not show titles"
        );
    }
}

#[cfg(test)]
mod index_cache_tests {
    use super::*;

    #[test]
    fn index_cache_round_trip_and_fingerprint_check() {
        let mut ix = Index {
            fingerprint: 42,
            logins: vec![Login {
                uid: "pl-a".into(),
                url: "http://x".into(),
                user: "u".into(),
                pass: "p".into(),
                agent: "a".into(),
                name: "A".into(),
            }],
            films: HashMap::new(),
            shows: HashMap::new(),
            movies: HashMap::new(),
            tv: HashMap::new(),
            by_stream: HashMap::new(),
            by_series: HashMap::new(),
            movie_order: vec![1],
            show_order: vec![2],
        };
        let mut movie = Info {
            tmdb: 1,
            title: "Alpha".into(),
            year: Some(2001),
            poster: Some("p".into()),
            backdrop: Some("b".into()),
            overview: Some("o".into()),
            genres: vec!["Drama".into()],
            rating: Some(7.5),
            ..Default::default()
        };
        finish_info(&mut movie);
        ix.movies.insert(1, movie);
        let mut show = Info {
            tmdb: 2,
            title: "Show".into(),
            network: Some("Net".into()),
            network_logo: Some("l".into()),
            status: Some("Running".into()),
            ..Default::default()
        };
        finish_info(&mut show);
        ix.tv.insert(2, show);
        ix.films.insert(
            1,
            vec![FilmCopy {
                login: 0,
                stream: "s1".into(),
                ext: "mkv".into(),
                quality: 300,
                added: 10,
                name: "Alpha".into(),
            }],
        );
        ix.by_stream.insert((0, "s1".into()), 1);
        ix.shows.insert(
            2,
            vec![ShowCopy {
                login: 0,
                series: "9".into(),
                quality: 400,
                added: 20,
            }],
        );
        ix.by_series
            .insert((0, "9".into()), (Some(2), "Show".into(), Some("c".into())));
        let path = std::env::temp_dir().join(format!(
            "jasktv-index-cache-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        save_index_cache(&path, 42, &ix).unwrap();
        let loaded = load_index_cache(&path, 42, &ix.logins).expect("matching fingerprint loads");
        assert_eq!(loaded.movies[&1].title, "Alpha");
        assert_eq!(loaded.movies[&1].search_title, "alpha");
        assert_eq!(loaded.films[&1][0].stream, "s1");
        assert_eq!(loaded.by_stream[&(0, "s1".into())], 1);
        assert!(
            load_index_cache(&path, 43, &ix.logins).is_none(),
            "changed inputs invalidate the cache"
        );
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod home_no_wait_tests {
    use super::*;

    fn bare_index() -> Arc<Index> {
        Arc::new(Index {
            fingerprint: 0,
            logins: vec![],
            films: HashMap::new(),
            shows: HashMap::new(),
            movies: HashMap::new(),
            tv: HashMap::new(),
            by_stream: HashMap::new(),
            by_series: HashMap::new(),
            movie_order: vec![1],
            show_order: vec![],
        })
    }

    fn api_no_index(tag: &str) -> (Arc<Api>, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "jasktv-home-no-wait-test-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        (Api::new(dir.clone()), dir)
    }

    /// Publishes exactly as `rebuild` does: store under `index_wait`, then notify.
    fn publish(api: &Api, ix: &Arc<Index>) {
        {
            let _guard = api.index_wait.lock().unwrap();
            *api.index.write().unwrap() = Some(ix.clone());
        }
        api.index_cv.notify_all();
    }

    #[test]
    fn only_no_body_home_skips_the_wait() {
        for kind in ["movies", "shows"] {
            assert!(home_no_wait(&["home", kind], false), "no-body home/{kind}");
            assert!(
                !home_no_wait(&["home", kind], true),
                "home/{kind} with a body keeps the wait"
            );
        }
        // Everything else keeps `wait_index`'s wait — in particular the endpoints
        // with no automatic client re-ask.
        for parts in [
            &["library"][..],
            &["watching"][..],
            &["title", "movie", "1"][..],
            &["sources", "movie", "1"][..],
            &["show-sources", "1"][..],
            &["search"][..],
            &["browse"][..],
            &["season", "1", "1"][..],
            &["probe"][..],
            &["home"][..],
            &["home", "other"][..],
            &[][..],
        ] {
            assert!(!home_no_wait(parts, false), "{parts:?} keeps the wait");
        }
    }

    #[test]
    fn home_ask_does_not_wait_for_the_publish_lock() {
        let (api, dir) = api_no_index("home");
        // Holding `index_wait` makes any path through `wait_index` block — it
        // locks `index_wait` right after its first `index()` check — until the
        // guard drops. The no-body Home path only reads `index()`, so it must
        // answer while the guard is held and nothing is published. The recv
        // timeout is a deadlock guard against the wait path, not a duration
        // assertion; ordering, not the clock, decides the outcome.
        let _publish_guard = api.index_wait.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let asker = api.clone();
        let ask = std::thread::spawn(move || {
            let _ = tx.send(asker.index_for(&["home", "movies"], false).is_some());
        });
        let published = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("Home ask blocked on the publish lock: it took the wait path");
        assert!(!published, "no index is published in this test");
        drop(_publish_guard);
        ask.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn published_index_serves_home_and_search() {
        let (api, dir) = api_no_index("ready");
        let ix = bare_index();
        publish(&api, &ix);
        for parts in [&["home", "shows"][..], &["search"][..]] {
            let got = api.index_for(parts, false).expect("index already published");
            assert!(Arc::ptr_eq(&got, &ix), "{parts:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod playback_tests {
    use super::*;

    #[test]
    fn any_address_makes_a_location_that_can_be_sent() {
        for (to, want) in [
            ("http://tv.example/movie/u/p/1.mkv?a=1&b=%20", "http://tv.example/movie/u/p/1.mkv?a=1&b=%20"),
            ("/media/7/file.mkv", "/media/7/file.mkv"),
            ("/torrent/Film%20(2025).mkv?index=1&play", "/torrent/Film%20(2025).mkv?index=1&play"),
            ("http://tv.example/séries/1.mkv", "http://tv.example/s%C3%A9ries/1.mkv"),
            ("http://tv.example/a b.mkv\r\nSet-Cookie: x=1", "http://tv.example/a%20b.mkv%0D%0ASet-Cookie:%20x=1"),
            (" http://tv.example/1.ts\n", "http://tv.example/1.ts"),
        ] {
            assert_eq!(location(to).expect(to).value.as_str(), want);
        }
        assert!(location("").is_none() && location(" \n").is_none());
    }

    #[test]
    fn a_saved_address_never_holds_the_token() {
        let core = "http://127.0.0.1:7000";
        let direct = |id: &str| format!("{core}/api/direct?k=own%3A{id}");
        // A file here, and a Jellyfin or another server's film, which core opens through itself with its token.
        assert_eq!(sources::saved_address("own:12", "D:\\Films\\a.mkv".into(), core), direct("12"));
        assert_eq!(sources::saved_address("own:jf-1", format!("{core}/s/secret/api/direct?k=own%3Ajf-1"), core), direct("jf-1"));
        let provider = "http://tv.example/movie/u/p/1.mkv";
        assert_eq!(sources::saved_address("movie|a|1", provider.into(), core), provider);
    }

    #[test]
    fn an_episode_name_survives_letters_whose_capitals_are_longer() {
        assert_eq!(episode_name("Μαΐου - S01E02 - Τίτλος"), "Τίτλος");
        assert_eq!(episode_name("Kırmızı s1e2 Bölüm"), "Bölüm");
        assert_eq!(episode_name("Μαΐου ΰΰΰΰ S01E02"), "Μαΐου ΰΰΰΰ S01E02");
    }

    #[test]
    fn a_backwards_range_has_no_frames() {
        assert!(range_refs(Some([20.0, 10.0]), 0.0, &[1; 1000], 100).is_empty());
        assert_eq!(range_refs(Some([10.0, 20.0]), 0.0, &[1; 1000], 10).len(), 10);
    }

    #[test]
    fn finding_a_redirect_leaves_no_connection_open() {
        let provider = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/movie/u/p/1.mkv", provider.local_addr().unwrap());
        let api = Api::new(std::env::temp_dir().join(format!("jasktv-redirect-{}", std::process::id())));
        for (reply, leads) in [
            // A body still on its way, so nothing but closing ends it.
            ("HTTP/1.1 302 Found\r\nLocation: http://cdn.example/1.mkv\r\nContent-Length: 5000000\r\n\r\n<html>", true),
            ("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/9\r\nContent-Length: 1\r\n\r\n", false),
        ] {
            let api = api.clone();
            let asked = format!("{address}?{leads}");
            let asking = {
                let asked = asked.clone();
                std::thread::spawn(move || api.redirected(&asked, None))
            };
            let (mut c, _) = provider.accept().unwrap();
            let mut buf = [0u8; 4096];
            assert!(c.read(&mut buf).unwrap() > 0);
            c.write_all(reply.as_bytes()).unwrap();
            let to = asking.join().unwrap();
            assert_eq!(to, if leads { "http://cdn.example/1.mkv".to_string() } else { asked });
            c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            // Closed (or reset, with bytes unread): never still open.
            match c.read(&mut buf) {
                Ok(n) => assert_eq!(n, 0),
                Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset, "{e}"),
            }
        }
        assert_eq!(api.known_redirect(&format!("{address}?true")).as_deref(), Some("http://cdn.example/1.mkv"));
        assert!(api.known_redirect(&format!("{address}?false")).is_none());
        // It sent the file itself: it isn't asked again (nothing accepts here, so asking would take 8 s).
        let started = Instant::now();
        assert_eq!(api.redirected(&format!("{address}?again"), None), format!("{address}?again"));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}

#[cfg(test)]
mod position_tests {
    use super::*;

    #[test]
    fn a_home_address_is_known() {
        for home in ["http://192.168.20.5:8096", "http://10.0.0.2/jf", "http://nas:8096", "https://nas.local", "http://[fd00::1]:80", "http://127.0.0.1:7000"] { assert!(at_home(home), "{home}"); }
        for away in ["https://tv.example.com", "http://100.80.1.2:7000", "http://8.8.8.8", "http://[2001:db8::1]:80", ""] { assert!(!at_home(away), "{away}"); }
    }

    #[test]
    fn your_own_file_is_continued_after_half_a_minute() {
        let at = |p: i64, own: bool| json!({"p": p, "d": 5_685_696, "t": 1, "own": own});
        assert!(meaningful(&at(30_322, true)) && !meaningful(&at(30_322, false)));
        assert!(!meaningful(&at(12_000, true)) && meaningful(&at(120_000, false)));
    }
}
