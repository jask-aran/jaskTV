//! The client API: everything a thin client (the Rune desktop and web clients, and the desktop app) needs to draw
//! zedTV, composed here once so every client shows the same thing.
//!
//!  - GET  /api/home/movies, /api/home/shows: the featured titles, shelves (TMDB's trending, new and popular lists
//!    limited to what the account's playlists have, plus "Recently added to your server") and the full list.
//!  - GET  /api/browse?kind=movies|shows&scope=all|server|playlists&playlist=<uid>&q=&genre=&sort=title|recent|year|rating&offset=&limit=:
//!    the complete merged catalogue (provider + owned, one card per TMDB identity, `owned`/`playlists`
//!    availability flags), filtered, sorted and paginated. Home stays the curated landing.
//!  - GET  /api/library: Keep watching and your own media. GET /api/watching: Keep watching alone.
//!  - GET  /api/devices: your other devices, whether each is on this network, and what it's playing.
//!    POST /api/devices/<id>/command: a remote command for one of them (the app's RemoteCommand JSON).
//!  - GET  /api/search?q=: films and shows by name. /api/search/titles, /all and /people: everything, in turn (find.rs).
//!  - GET  /api/title/<movie|show>/<tmdb id>: TMDB's details (logo, cast, age rating, More like this) and what can be
//!    played (provider copies, provider episodes, your own files), each with its saved position. With now=1, at once, what
//!    is known here: "coming" says what else a page asked for without it will have ("details", "files").
//!  - GET  /api/anime/<movie|show>/<tmdb id>: what AniList adds to an anime's page: its parts in order, the next episode,
//!    its names, studio and score (anime/page.rs). Asked for once the page is up.
//!  - GET  /api/season/<tmdb id>/<n>: TMDB's episode guide for a show nothing can play.
//!  - GET  /api/scores/<imdb id>: IMDb, Rotten Tomatoes and Metacritic.
//!  - POST /api/anime/scores, GET /api/anime/known: AniList's scores for anime cards (anime/scores.rs).
//!  - POST /api/position {"key", "p", "d"} (ms): where playback is. Provider titles go to the account (the "wp"
//!    records the phone and TV sync), and so do your own files', so every device resumes at the same place.
//!
//! The playlists' film and series lists are read from core's cached copies (provider.rs) and joined with core's TMDB
//! matches (matcher.rs) in the background; a request reads the latest join and never waits for it.

use crate::Core;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) mod gate;
pub(crate) mod addons;
mod catalogue;
pub(crate) mod coming;
pub(crate) mod downloads;
mod debrid;
mod ext_titles;
mod files;
mod find;
mod jellyfin;
mod import;
mod media_servers;
mod introdb;
mod mdblist;
mod addon_catalog;
pub(crate) mod live;
mod live_look;
mod live_made;
mod live_pages;
mod marks;
mod personal;
pub(crate) mod manage;
mod remote_media;
mod scores_known;
mod series;
mod servers;
mod source_policy;
mod sources;
mod subtitle_addons;
mod subtitles;
pub(crate) mod phone_form;
pub(crate) mod profiles;
mod torrent_health;
use gate::{Kind, Lease, Leave, Player, GATE};
use source_policy::SourcePolicy;
use catalogue::{Entry, Index, Keeper, List, Wanted};
mod warm;
pub(crate) mod whats_on;

pub struct Api {
    /// The core this belongs to, for answers given from a thread of their own (set by `run`).
    core: std::sync::OnceLock<std::sync::Weak<Core>>,
    phone_form: phone_form::PhoneForm,
    live: live::Guide,
    titles: ext_titles::ExtTitles,
    debrid: debrid::Debrid,
    whats_on: whats_on::WhatsOn,
    live_pages: live_pages::Pages,
    addons: addons::Addons,
    subtitles: subtitles::Subtitles,
    subtitle_addons: subtitle_addons::SubtitleAddons,
    /// Offers just listed, by opaque id: their language and name for the track's meta (never their URL).
    addon_offers: Mutex<Vec<(String, String, String, Instant)>>,
    servers: media_servers::Servers,
    remote_media: remote_media::RemoteMedia,
    watched: Mutex<Option<Watched>>,
    warm: warm::Warmer,
    /// Whether the index was built with everything it's made from: false while a device that just signed in gets it.
    whole: AtomicBool,
    /// What isn't here yet is only the newest: the device was off for a day or more.
    late: AtomicBool,
    /// The sign-in that is getting it, and since when.
    begun: Mutex<(u64, Instant)>,
    series_loads: crate::flight::Flights<Arc<Vec<series::Episode>>>,
    /// Files whose details are being read for a page: whoever else asks meanwhile shares the answer.
    probe_loads: crate::flight::Flights<Value>,
    index: RwLock<Option<Arc<Index>>>,
    /// Keeps the catalogue up to date, once it's open.
    keeper: Mutex<Option<Keeper>>,
    building: AtomicBool,
    index_wait: Mutex<()>,
    index_cv: Condvar,
    dir: PathBuf,
    /// First-view responses for the main pages, served before the catalogue index is ready.
    views: crate::cache::ViewCache,
    /// Discovery's rows for the profile on this device.
    personal: personal::Personal,
    /// Saved positions of your own files (key "own:<file id>"): {"p", "d", "t"} in ms.
    own: Mutex<serde_json::Map<String, Value>>,
    /// Fingerprint-detected intro/credits by media key ({"intro", "credits"}), from prints clients
    /// sent during playback; the ranges also sync as "sk" records when signed in.
    /// Each as text: they are mostly fingerprints, whose numbers take ten times as much parsed, and one is looked at when
    /// something is played.
    skips: Mutex<HashMap<String, Box<serde_json::value::RawValue>>>,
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
    /// Files a page would say more of, not read yet as a device was in use (`idle_files`).
    wanted_files: Mutex<Vec<String>>,
    rankings: Mutex<HashMap<&'static str, (Instant, Arc<Vec<(&'static str, Vec<i64>)>>)>>,
    series: Mutex<HashMap<String, (Instant, Arc<Vec<series::Episode>>)>>,
    series_refreshes: Arc<Mutex<HashMap<String, Instant>>>,
    /// What ffprobe said about a media key's file: {duration, video, audio, width, height}.
    probes: Mutex<sources::KeptMap<Value>>,
    /// The same for the playlists' files, on disk.
    files: files::Files,
    /// Where a provider URL redirects to, for a few minutes: each request ffmpeg makes to the provider's own URL is
    /// two round trips (the redirect, then the file), and a seek in an MKV makes about six requests.
    redirects: Mutex<HashMap<String, (Instant, String)>>,
    /// Providers (scheme and host) that send files themselves instead of redirecting: asking them where one is takes
    /// the account's stream for a moment, and the player would be refused.
    straight: Mutex<HashSet<String>>,
    /// The torrents the last searches found, by source key (sources.rs).
    torrents: Mutex<HashMap<String, sources::Torrent>>,
    /// Those that were opened, by key, kept for the next start: what they were, for a list that hasn't searched.
    opened_torrents: Mutex<HashMap<String, sources::Torrent>>,
    /// Torrents that didn't open lately, by hash.
    failed_torrents: Mutex<HashMap<String, Instant>>,
    /// Debrid links just opened, by torrent key and service with key fingerprint, for the play that follows its probe.
    torrent_links: Mutex<Vec<(String, String, String, Instant)>>,
    /// Provider files' sizes in bytes, by media key (asked once: a one-byte range request).
    sizes: Mutex<sources::KeptMap<u64>>,
    /// The derived owned catalogue (see owned_snapshot), keyed by the source revisions it was built
    /// from: rebuilt only when local media, Jellyfin, remote media or probe dimensions change.
    owned_cache: Mutex<Option<(OwnedRevs, Arc<Vec<Owned>>)>>,
    /// Serializes snapshot rebuilds (single-flight); only ever held by the one rebuilding thread.
    owned_build: Mutex<()>,
    probes_rev: AtomicU64,
    owned_calls: AtomicU64,
    owned_hits: AtomicU64,
    owned_debug: bool,
    /// Tests drive the catalogue loop's waits in turn and hear how each went.
    #[cfg(test)]
    catalogue_rest: Mutex<Option<(std::collections::VecDeque<Duration>, std::sync::mpsc::Sender<RestEvent>)>>,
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

#[derive(Clone, PartialEq)]
struct Login {
    uid: String,
    url: String,
    user: String,
    pass: String,
    agent: String,
    name: String,
}

/// One playlist's copy of a film; `name` is the provider's own title for it ("4K | HDR | Title (2025) MULTI"), whose tags say which version it is.
#[derive(Clone)]
struct FilmCopy {
    login: usize,
    stream: String,
    ext: String,
    quality: i32,
    added: i64,
    name: String,
}
#[derive(Clone)]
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
}

/// Shelves made from a playlist's own words, for a home nobody ranks: what came last, this year's, and what is rated
/// well. No title is in two of them.
fn own_shelves(ix: &Index, shows: bool, year: i64) -> Vec<(&'static str, String, Vec<i64>)> {
    const EACH: usize = 18;
    let mut used = HashSet::new();
    // Enough of each that what the ones before it took can be left out.
    let mut take = |all: Vec<i64>| -> Vec<i64> { all.into_iter().filter(|id| used.insert(*id)).take(EACH).collect() };
    let recent = take(ix.leading(shows, "true", "added", EACH));
    let new = take(ix.leading(shows, &format!("year = {year}"), "added", 2 * EACH));
    // A ten is one person's vote.
    let good = take(ix.leading(shows, &format!("year >= {} AND rating >= 6.5 AND rating < 9.4", year - 5), "CAST(rating * 1000 AS INTEGER)", 3 * EACH));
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
pub(crate) const MADE_UP: i64 = 1 << 44;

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
            "macAddress": t("macAddress"), "enabled": p["enabled"] != false,
            "source": crate::provider::source_key(t("kind"), t("url").trim_end_matches('/'), t("username")) })
    }).collect());
    // What came of each: how much is in its lists, and why one wouldn't come.
    for r in &mut rows {
        let source = r["source"].take();
        let counts = core.provider.counts(source.as_str().unwrap_or(""));
        if let (Some(r), Some(c)) = (r.as_object_mut(), counts.as_object()) { r.remove("source"); r.extend(c.clone()); }
    }
    rows.sort_by_key(|r| r["name"].as_str().unwrap_or("").to_lowercase());
    Value::Array(rows)
}

/// What core calls itself to a provider that wasn't given a name to use.
const PLAYER: &str = "OpenTV/0.1 (Android)";

fn agent_named(name: &str, secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(secs)).timeout(Duration::from_secs(secs)).user_agent(if name.is_empty() { PLAYER } else { name }).build()
}

/// The server, username and password in a provider's one long address (`…/get.php?username=…&password=…`).
fn login_in(url: &str) -> Option<(String, String, String)> {
    let (path, query) = url.split_once('?')?;
    let page = path.rsplit('/').next()?;
    if !["get.php", "player_api.php", "panel_api.php", "xmltv.php"].contains(&page) { return None; }
    let of = |k: &str| query.split('&').find_map(|p| p.strip_prefix(k)?.strip_prefix('=')).map(crate::decode).filter(|v| !v.is_empty());
    Some((path[..path.len() - page.len()].trim_end_matches('/').to_string(), of("username")?, of("password")?))
}

/// Why a provider couldn't be asked. Never its address, which can hold the login.
fn why_not(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(401 | 403, _) => "The provider refused. Check the username and password.".into(),
        ureq::Error::Status(404, _) => "There’s nothing at that address. Check it for a typing mistake.".into(),
        ureq::Error::Status(code, _) => format!("The provider has a problem of its own (error {code}). Try again later."),
        ureq::Error::Transport(t) => match t.kind() {
            ureq::ErrorKind::Dns | ureq::ErrorKind::InvalidUrl => "No server has that address. Check it for a typing mistake.".into(),
            _ => "That server isn’t answering. Check the address and its number after the colon.".into(),
        },
    }
}

/// Whether an Xtream provider lets this login in, and if not, why.
fn xtream_answer(server: &str, user: &str, pass: &str, agent: &ureq::Agent) -> Result<(), String> {
    let check = format!("{server}/player_api.php?username={}&password={}", crate::search::enc(user), crate::search::enc(pass));
    let v = agent.get(&check).call().map_err(why_not)?.into_json::<Value>().map_err(|_| "That address isn’t an Xtream provider’s.".to_string())?;
    login_said(&v)
}

fn login_said(v: &Value) -> Result<(), String> {
    let u = &v["user_info"];
    if !u.is_object() { return Err("That address isn’t an Xtream provider’s.".into()); }
    // Said as a number or as a word, by provider.
    let auth = u["auth"].as_i64().or_else(|| u["auth"].as_str().and_then(|a| a.parse().ok()));
    if auth == Some(0) { return Err("The username or password isn’t right.".into()); }
    match u["status"].as_str().unwrap_or("").to_ascii_lowercase().as_str() {
        "expired" => Err("That account has expired. Renew it with your provider.".into()),
        "banned" | "disabled" => Err("The provider has switched that account off. Ask them why.".into()),
        _ => Ok(()),
    }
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
    let (mut kind, mut username, mut password) = (kind, text("username"), text("password"));
    // Providers send one long address with the login in it. As Xtream it has the movies and shows too.
    let inside = login_in(&url);
    if let Some((server, user, pass)) = inside.filter(|_| username.is_empty() && password.is_empty() && kind != "STALKER") {
        if kind == "XTREAM" || xtream_answer(&server, &user, &pass, &agent_named("", 10)).is_ok() {
            (kind, url, username, password) = ("XTREAM".into(), server, user, pass);
        }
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
    let mac = text("macAddress");
    let ua = Some(text("userAgent")).filter(|u| !u.is_empty()).unwrap_or_else(|| PLAYER.to_string());
    let agent = |secs: u64| agent_named(&ua, secs);
    match kind.as_str() {
        "XTREAM" => {
            if username.is_empty() || password.is_empty() {
                return err("Enter the username and password");
            }
            if let Err(e) = xtream_answer(&url, &username, &password, &agent(10)) { return (400, json!({ "error": e })); }
        }
        "M3U" => match agent(15).get(&url).call() {
            Ok(r) => {
                use std::io::Read as _;
                // As bytes: the cut can fall inside a letter, and older lists aren't UTF-8.
                let mut head = Vec::new();
                let _ = r.into_reader().take(4096).read_to_end(&mut head);
                let head = String::from_utf8_lossy(&head);
                if !head.trim_start_matches(|c: char| c == '\u{feff}' || c.is_whitespace()).to_lowercase().starts_with("#extm3u") {
                    return err("There’s no playlist at that address. It should be the link to an M3U file.");
                }
            }
            Err(e) => return (400, json!({ "error": why_not(e) })),
        },
        _ => {
            if mac.is_empty() {
                return err("Enter the MAC address");
            }
            if !core.provider.stalker_handshake_ok(&url, &mac, &ua) {
                return err("The portal didn’t accept that MAC address.");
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
    match core.link.put_and_share("pl", &uid, value, |r| core.lan.share(r)) {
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

/// When core may open playlist files by itself, for what they are and for finding intros: "3-6", in the hours of the device
/// that does it, or "off". Without one, 3 to 6 in the morning.
const READ_HOURS: &str = "readHours";

/// Whether `minute` of the day is within the hours that were set.
fn within_hours(set: Option<&str>, minute: u32) -> bool {
    let hours = |t: &str| { let (a, b) = t.split_once('-')?; Some((a.parse::<u32>().ok()? % 24, b.parse::<u32>().ok()? % 24)) };
    if set == Some("off") { return false; }
    let (from, to) = set.and_then(hours).unwrap_or((3, 6));
    let at = minute / 60;
    if from < to { from <= at && at < to } else { at >= from || at < to }
}

/// Whether it's the time for that now, and nobody is about.
pub(crate) fn reading_time(core: &Core) -> bool {
    let open = core.link.synced(|s| within_hours(s.settings.get(READ_HOURS).and_then(Value::as_str), crate::skips::local_minute()));
    open && !crate::skips::idle_rests()
}

/// Settings a client enrols into sync: one record per key, so devices changing different
/// settings never collide (the app's st collection, written through core).
/// Where this account's own builds are, each as it is made: {"from": [addresses, the nearest first], "key": what they are signed with}.
/// It is the account's, not the app's: nobody else is offered them.
const CANARY: &str = "canary";

const ENROLLED_KEYS: [&str; 10] = [
    READ_HOURS,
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
        // The relay's address is plain; its key is a secret, as the others are, and is only said to be set.
        if let Some(v) = s.settings.get("relayUrl") {
            values.insert("relayUrl".to_string(), v.clone());
        }
        json!({ "tmdbKey": masked("tmdbKey"), "omdbKey": masked("omdbKey"), "mdblistKey": masked("mdblistKey"), "relayKey": masked("relayKey"), "values": values })
    })
}

/// Sets (or clears, with null/empty) API keys and enrolled settings: st records, local while signed out.
fn set_settings(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else {
        return (400, json!({ "error": "expected settings keys" }));
    };
    let mut keys: Vec<&str> = vec!["tmdbKey", "omdbKey", "mdblistKey", "relayUrl", "relayKey"];
    keys.extend(ENROLLED_KEYS);
    keys.push(CANARY);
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

/// Whether a player's request asks for a pane beside the others it has (`beside=1`).
fn beside_request(request: &tiny_http::Request) -> bool {
    request.url().split_once('?').is_some_and(|(_, q)| crate::parse_query(q).get("beside").is_some_and(|v| v == "1"))
}

/// Removes the play row a request inserted if it fails before giving the player anything to play.
struct Opening<'a> {
    login: Option<&'a str>,
    key: &'a str,
    committed: bool,
}

impl Opening<'_> {
    fn done(&mut self) {
        self.committed = true;
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        if !self.committed {
            if let Some(login) = self.login {
                GATE.heard(login, self.key, true);
            }
        }
    }
}

/// Who is playing: the account device behind a carried away tunnel, or the address at home.
fn player(request: &tiny_http::Request) -> Player {
    let Some(addr) = request.remote_addr() else { return Player::Near(None) };
    match crate::away::carried_device(*addr) {
        Some(device) => Player::Away(device),
        None => Player::Near(Some(addr.ip())),
    }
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
    ix.show_of(login, series)?.0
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

/// A page of everything there is as cards, in the shape browse, home and search have always had, and how many there are.
fn catalogue_page(ix: &Index, owned: &Arc<Vec<Owned>>, wanted: &Wanted) -> (Vec<Value>, usize) {
    let (entries, total) = ix.page(owned, wanted);
    (entries.into_iter().filter_map(|e| entry_card(owned, wanted.shows, e)).collect(), total)
}

fn entry_card(owned: &[Owned], show: bool, e: Entry) -> Option<Value> {
    Some(match e {
        Entry::Listed { info, quality, added, owned } => {
            let mut card = info_card(&info, show, quality);
            card["added"] = json!(added);
            card["playlists"] = json!(true);
            card["owned"] = json!(owned);
            card
        }
        Entry::Owned(slot) => {
            let mut card = owned.get(slot)?.card.clone();
            card["owned"] = json!(true);
            if card["playlists"].is_null() {
                card["playlists"] = json!(false);
            }
            card
        }
    })
}

/// A Simkl sign-in waiting for approval: the code the TV shows and the device code to poll with.
struct PendingSimkl {
    device_code: String,
    user_code: String,
    expires_at: i64,
}
static SIMKL_PENDING: std::sync::LazyLock<Mutex<HashMap<String, PendingSimkl>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Serialises cancelling a Simkl sign-in with saving its finished connection, so one cannot overtake the other.
fn simkl_sign_in_gate() -> std::sync::MutexGuard<'static, ()> {
    static GATE: std::sync::LazyLock<Mutex<()>> = std::sync::LazyLock::new(|| Mutex::new(()));
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn remove_simkl_pending(profile: &str) {
    SIMKL_PENDING.lock().unwrap_or_else(|e| e.into_inner()).remove(profile);
}

fn cancel_simkl_pending(profile: &str) {
    let _gate = simkl_sign_in_gate();
    remove_simkl_pending(profile);
}

/// Save a finished Simkl sign-in only while the same device code is still waiting, with cancel excluded.
fn complete_simkl_sign_in<T>(
    profile: &str,
    device_code: &str,
    save: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let _gate = simkl_sign_in_gate();
    let waiting = SIMKL_PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(profile)
        .is_some_and(|p| p.device_code == device_code);
    if !waiting {
        return Err("That Simkl sign-in was cancelled.".into());
    }
    let value = save()?;
    remove_simkl_pending(profile);
    Ok(value)
}

fn simkl_pending_code(profile: &str) -> Option<String> {
    let now = now_ms();
    let mut all = SIMKL_PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if all.get(profile).is_some_and(|p| now >= p.expires_at) {
        all.remove(profile);
    }
    all.get(profile).map(|p| p.user_code.clone())
}

/// Cancel any sign-in code waiting for [profile] in either service.
pub(crate) fn cancel_pending_sign_ins(profile: &str) {
    let _gate = simkl_sign_in_gate();
    crate::integrations::trakt::cancel(profile);
    remove_simkl_pending(profile);
}

/// What Settings shows for both watch-history services: only what is stored here, no request.
fn integrations_status(core: &Core) -> Value {
    use crate::integrations::{state, Service};
    let profile = core.link.profile();
    let services: Vec<Value> = [Service::Trakt, Service::Simkl].into_iter().map(|service| {
        let conn: Option<state::Connection> = core.link.synced(|s| s.settings.get(&service.connection_key(&profile)).cloned())
            .and_then(|v| serde_json::from_value(v).ok());
        let st: Option<state::State> = core.link.synced(|s| s.settings.get(&service.state_key(&profile)).cloned())
            .and_then(|v| serde_json::from_value(v).ok());
        let connected = conn.as_ref().is_some_and(|c| !c.token.trim().is_empty());
        let code = match service {
            Service::Trakt => crate::integrations::trakt::pending_code(&profile),
            Service::Simkl => simkl_pending_code(&profile),
        };
        json!({
            "name": service.name(), "connected": connected,
            "user": conn.map(|c| c.user).unwrap_or_default(), "code": code,
            "lastSync": st.as_ref().and_then(|s| s.last_sync),
            "lastError": st.as_ref().and_then(|s| s.last_error.clone()),
            "pending": st.as_ref().map_or(0, |s| s.pending.len()),
            "partial": st.as_ref().map_or(0, |s| s.unresolved.len()),
        })
    }).collect();
    json!({ "profile": profile, "services": services })
}

fn server_prefix(id: &str) -> bool {
    media_servers::Kind::ALL.iter().any(|k| id.starts_with(k.prefix()))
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

#[cfg(test)]
#[derive(Debug)]
enum RestEvent {
    Entered(Duration),
    Done(Duration, u64, usize),
}

/// Rests the catalogue loop until the VOD lists move past `seen` or `wait` ends, returning the version then.
fn wait_for_vod(provider: &crate::provider::Provider, seen: u64, wait: Duration) -> u64 {
    provider.wait_vod(seen, wait)
}

impl Api {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        let own = std::fs::read(dir.join("positions.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let files_kept = files::Files::open(&dir);
        let skips: HashMap<String, Box<serde_json::value::RawValue>> = std::fs::read(dir.join("skips.json"))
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
            phone_form: Default::default(),
            live: Default::default(),
            whats_on: whats_on::WhatsOn::new(dir.join("live")),
            live_pages: Default::default(),
            titles: ext_titles::ExtTitles::at(&dir),
            debrid: debrid::Debrid::new(),
            addons: addons::Addons::at(&dir),
            subtitles: subtitles::Subtitles::at(&dir),
            subtitle_addons: subtitle_addons::SubtitleAddons::at(&dir),
            addon_offers: Mutex::new(Vec::new()),
            servers: media_servers::Servers::all(dir.clone()),
            remote_media: remote_media::RemoteMedia::new(dir.join("remote-media.cache")),
            watched: Mutex::new(None),
            warm: warm::Warmer::default(),
            whole: AtomicBool::new(false),
            late: AtomicBool::new(false),
            begun: Mutex::new((u64::MAX, Instant::now())),
            series_loads: crate::flight::Flights::new(),
            probe_loads: crate::flight::Flights::new(),
            index: RwLock::new(None),
            keeper: Mutex::new(None),
            building: AtomicBool::new(false),
            index_wait: Mutex::new(()),
            index_cv: Condvar::new(),
            opened_torrents: Mutex::new(sources::opened_torrents(&dir)),
            dir,
            views,
            personal: personal::Personal::default(),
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
            wanted_files: Mutex::default(),
            series: Mutex::new(HashMap::new()),
            series_refreshes: Arc::new(Mutex::new(HashMap::new())),
            probes: Mutex::new(sources::KeptMap::default()),
            files: files_kept,
            redirects: Mutex::new(HashMap::new()),
            straight: Mutex::new(HashSet::new()),
            torrents: Mutex::new(HashMap::new()),
            failed_torrents: Mutex::new(HashMap::new()),
            torrent_links: Mutex::new(Vec::new()),
            sizes: Mutex::new(sources::KeptMap::default()),
            owned_cache: Mutex::new(None),
            owned_build: Mutex::new(()),
            probes_rev: AtomicU64::new(0),
            owned_calls: AtomicU64::new(0),
            owned_hits: AtomicU64::new(0),
            owned_debug: std::env::var_os("JASKTV_OWNED_DEBUG").is_some(),
            #[cfg(test)]
            catalogue_rest: Mutex::new(None),
        })
    }

    /// Keeps the join fresh: at start, then every ten minutes (the lists change a few times a day).
    pub fn run(self: Arc<Self>, core: Arc<Core>) {
        self.hold(&core);
        crate::integrations::provide(crate::integrations::Service::Trakt, crate::integrations::trakt::open);
        crate::integrations::provide(crate::integrations::Service::Simkl, crate::integrations::simkl::open);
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
                    core.api.servers.keep(&core, &mut read);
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
        let started_at = Instant::now();
        // The saved catalogue first: a title tapped right after opening waits for it.
        self.build_whole(&core);
        let mut tidied = Instant::now();
        loop {
            // Nothing to build from yet, and each part that comes would be a build of its own.
            if self.settling(&core) && !self.all_here(&core) {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            // Only what changed is taken over, so this is mostly a look. While video plays through this process the look
            // waits: the catalogue there is does until it's over.
            let playing = core.link.in_app() && self.index().is_some() && crate::skips::playback_wanted();
            let seen = core.provider.vod_version();
            if !playing {
                self.build_whole(&core);
            }
            // Idle skip fingerprinting (provider episode fetches + audio work) is
            // launch-adjacent background load: on embedded Android it waits until
            // the session has settled, instead of starting with the first rebuild.
            let embedded_android = core.link.in_app() && cfg!(target_os = "android");
            if !embedded_android || started_at.elapsed() >= Duration::from_secs(180) {
                self.idle_skips(&core);
            }
            if tidied.elapsed() >= Duration::from_secs(60) && !(core.link.in_app() && crate::has_window()) {
                tidied = Instant::now();
                if let Some(ix) = self.index() { ix.rest(); }
                if let Some(k) = self.keeper.lock().unwrap().as_ref() { k.rest(); }
                core.matcher.with_db(catalogue::shrink);
                crate::give_back_memory();
            }
            // Films that have just come are what someone waits for: a first playlist's most of all. Sleep until
            // the lists move (or ten seconds pass) rather than looking twice a second.
            #[cfg(test)]
            let rest_seam = {
                let mut rest = self.catalogue_rest.lock().unwrap();
                rest.as_mut().and_then(|(waits, events)| {
                    let wait = waits.pop_front()?;
                    let _ = events.send(RestEvent::Entered(wait));
                    Some(wait)
                })
            };
            #[cfg(test)]
            let wait = rest_seam.unwrap_or(Duration::from_secs(10));
            #[cfg(not(test))]
            let wait = Duration::from_secs(10);
            #[cfg(test)]
            let at = Instant::now();
            let now = wait_for_vod(&core.provider, seen, wait);
            #[cfg(test)]
            if rest_seam.is_some() {
                let emptied = {
                    let mut rest = self.catalogue_rest.lock().unwrap();
                    let emptied = match rest.as_mut() {
                        Some((waits, events)) => {
                            let _ = events.send(RestEvent::Done(at.elapsed(), now, core.provider.vod_checks()));
                            waits.is_empty()
                        }
                        None => false,
                    };
                    if emptied {
                        *rest = None;
                    }
                    emptied
                };
                if emptied {
                    return;
                }
            }
            let _ = now;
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
        let done = self.refresh_catalogue(core);
        self.building.store(false, Ordering::SeqCst);
        match done {
            Ok(Some(ix)) => eprintln!("api: {} films, {} shows ready in {:.2}s", ix.count(false), ix.count(true), started.elapsed().as_secs_f32()),
            Ok(None) => {}
            Err(e) => eprintln!("api: the catalogue couldn't be brought up to date: {e}"),
        }
    }

    /// Takes over what changed in the playlists and their matches (catalogue.rs), and publishes the catalogue when that is
    /// anything to see, or there was none yet.
    fn refresh_catalogue(&self, core: &Core) -> Result<Option<Arc<Index>>, String> {
        let logins = logins(core);
        let nobody = core.tmdb_key().is_empty();
        let mut lists = Vec::new();
        for l in &logins {
            let source = crate::provider::source_key("XTREAM", &l.url, &l.user);
            let words = nobody || !core.matcher.has_matches(&source);
            for (shows, action) in [(false, "get_vod_streams"), (true, "get_series")] {
                // However old: a provider that's down for a week doesn't empty the library.
                let file = core.provider.cached_file(&source, action);
                let stamp = file.as_ref().and_then(|_| core.provider.content_stamp(&source, action)).map_or_else(String::new, |(len, hex)| format!("{len} {hex}"));
                lists.push(List { src: l.uid.clone(), source: source.clone(), shows, stamp, file, words });
            }
        }
        let mut held = self.keeper.lock().unwrap();
        if held.is_none() {
            *held = Some(Keeper::open(&self.dir, Some(core.matcher.file()))?);
        }
        let keeper = held.as_mut().unwrap();
        let mut changed = false;
        if keeper.stale(&lists) {
            let (seen, noted) = match keeper.update(&lists) {
                Ok(done) => done,
                Err(e) => {
                    if matches!(e.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)) {
                        // Everything in it can be had again: the next look makes it anew.
                        *held = None;
                        *self.index.write().unwrap() = None;
                        Keeper::forget(&self.dir);
                    }
                    return Err(e.to_string());
                }
            };
            changed = seen;
            core.matcher.taken_over(noted);
        }
        drop(held);
        if !changed && self.index().is_some_and(|ix| ix.logins == logins) {
            return Ok(None);
        }
        let index = Arc::new(Index::open(&self.dir, logins)?);
        {
            let _guard = self.index_wait.lock().unwrap();
            *self.index.write().unwrap() = Some(index.clone());
        }
        self.index_cv.notify_all();
        if index.count(false) + index.count(true) > 0 {
            self.warm.request();
        }
        Ok(Some(index))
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
        if self.settling(core) || self.index().is_none() {
            return None;
        }
        let parts: Vec<&str> = page.split('/').collect();
        let query = HashMap::from([("compact".to_string(), "1".to_string())]);
        self.handle(core, &parts, &query, None).filter(|(code, _)| *code == 200).map(|(_, v)| lent(v, &core.link.profile()))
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
        if !matches!(parts, ["home", "movies" | "shows"] | ["library"] | ["title", ..] | ["season", ..]) {
            return None;
        }
        let asked: Vec<String> = query.iter().map(|(k, v)| format!("{}={}", crate::search::enc(k), crate::search::enc(v))).collect();
        let got = crate::logins::fetch(core, &format!("/api/{}?{}", parts.join("/"), asked.join("&")), Duration::from_secs(6))?;
        serde_json::from_slice(&got.body).ok().map(|v| lent(v, &core.link.profile()))
    }

    fn from_device(core: &Core, parts: &[&str]) -> Option<Value> {
        let got = crate::home::page_of_another(core, &parts.join("/"), Duration::from_secs(4))?;
        serde_json::from_slice(&got.body).ok().map(|v| lent(v, &core.link.profile()))
    }

    fn index(&self) -> Option<Arc<Index>> {
        self.index.read().unwrap().clone()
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
            if let Some(index) = self.index() {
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

    /// The guide's window (`/api/live`), as text: with a large playlist it is over ten megabytes. The first ask gets the last
    /// one saved, as `handle`'s pages do.
    pub fn live_window(&self, core: &Core, query: &HashMap<String, String>) -> String {
        let key = view_cache_key(&["live"], query).map(|k| profiles::view_of(k, &core.link.profile())).unwrap_or_default();
        if self.views.first_request(&key) {
            if let Some(rest) = self.views.get_text(&key).as_deref().and_then(|v| v.strip_prefix('{')) {
                return format!("{{\"cached\":true,{rest}");
            }
        }
        let (text, empty) = self.live.window_text(core, query);
        // Nothing, after something: the lists couldn't be read just now.
        if !empty || self.views.get_text(&key).is_none() {
            self.views.put_text(&key, text.clone());
        }
        text
    }

    /// Answers /api/… for an in-process caller: a body means POST, no body means GET.
    pub fn handle(
        &self,
        core: &Core,
        parts: &[&str],
        query: &HashMap<String, String>,
        body: Option<&[u8]>,
    ) -> Option<(u16, Value)> {
        if body.is_some() {
            self.handle_method(core, &tiny_http::Method::Post, parts, query, body)
        } else {
            self.handle_method(core, &tiny_http::Method::Get, parts, query, body)
        }
    }

    /// Answers /api/…; None for a path it doesn't know. The method is carried through so reads never mutate.
    pub fn handle_method(
        &self,
        core: &Core,
        method: &tiny_http::Method,
        parts: &[&str],
        query: &HashMap<String, String>,
        body: Option<&[u8]>,
    ) -> Option<(u16, Value)> {
        if let Some(answer) = self.plus_routes(core, parts, query, body) {
            return Some(answer);
        }
        let view_key = if body.is_none() {
            view_cache_key(parts, query).map(|k| profiles::view_of(k, &core.link.profile()))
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
            // What the torrent playing a key is doing, for Stream info: asked only while the panel is open.
            ["torrent", "stats"] => return Some((200, self.torrent_stats(core, query))),
            // What is held in memory, for whoever is looking for it. ?tidy=1 gives back what is free first.
            ["memory"] => {
                if query.contains_key("tidy") { crate::give_back_memory(); }
                return Some((200, json!({ "heap": crate::heap_in_use(), "live": self.live.weight(), "channels": self.whats_on.channels().map(|c| c.channels.len()) })));
            }
            ["profiles"] => {
                let Some(b) = body else { self.trigger_history("app-foreground"); return Some((200, self.profiles(core))) };
                return Some(match serde_json::from_slice::<Value>(b).map_err(|e| e.to_string()).and_then(|v| self.set_profile(core, &v)) {
                    Ok(v) => (200, v),
                    // Said in so many words, which the page shows: a refusal's own words don't reach it.
                    Err(e) => (200, json!({ "error": e })),
                });
            }
            // What the profile this device is on asked to be told of (reminders.rs).
            ["reminders"] => {
                let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or_default();
                return Some((200, crate::reminders::answer(&core.link, &v, now_ms())));
            }
            ["downloads", rest @ ..] => return Some(downloads::answer(core, rest, query, body)),
            ["recordings", ..] if !crate::recordings_routes::ON => return Some((404, json!({ "error": "Recording is switched off in this version." }))),
            ["recordings", rest @ ..] => {
                if let Some(owned) = self.core() {
                    return Some(crate::recordings_routes::answer_method(&owned, rest, query, body, method));
                }
                return Some(crate::recordings_routes::answer_core_method(core, rest, query, body, method));
            }
            // For the media server to fetch, which has the lists for it too.
            [what @ ("save" | "save-batch")] if body.is_some_and(downloads::for_the_server) => return Some(downloads::save_there(core, what, body)),
            ["jellyfin", "discover"] => return Some(jellyfin::discover()),
            ["jellyfin"] => return Some((200, self.servers.status_kind(core, media_servers::Kind::Jellyfin))),
            ["media-servers"] => return Some((200, self.servers.status(core))),
            ["addons"] => return Some((200, self.addon_status(core))),
            ["addons", "opened"] => return Some((200, self.addons.opened(query.get("k").map_or("", String::as_str)))),
            ["addons", "rows"] if body.is_some() => {
                let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
                return Some(match self.addons.set_row(core, &v) {
                    Ok(()) => {
                        let _ = core.lan.tell_all(json!({ "type": "settingsChanged", "what": "addons" }));
                        (200, self.addon_status(core))
                    }
                    Err(e) => (400, json!({ "error": e })),
                });
            }
            ["addons", action] if body.is_some() => {
                let (code, mut v) = self.addons.action(core, action, body);
                if code == 200 && matches!(*action, "add" | "remove" | "limit") {
                    v = self.addon_status(core);
                    let _ = core.lan.tell_all(json!({ "type": "settingsChanged", "what": "addons" }));
                }
                return Some((code, v));
            }
            ["jellyfin", action] if body.is_some() => {
                return Some(self.servers.action(core, media_servers::Kind::Jellyfin, action, body))
            }
            ["servers", kind, action] if body.is_some() => {
                let Some(kind) = media_servers::Kind::parse(*kind) else { return Some((404, json!({ "error": "Unknown media server." }))) };
                return Some(self.servers.action(core, kind, action, body));
            }
            ["mdblist"] => return Some((200, mdblist::status(core))),
            ["mdblist", "lists"] if body.is_some() => {
                let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
                return Some(match mdblist::set_row(core, &v) {
                    Ok(()) => (200, mdblist::status(core)),
                    Err(e) => (400, json!({ "error": e })),
                });
            }
            ["mdblist", "ratings", kind @ ("movie" | "show"), id] => {
                let Ok(id) = id.parse::<i64>() else { return Some((400, json!({ "error": "bad id" }))); };
                if id <= 0 { return Some((400, json!({ "error": "bad id" }))); }
                return Some((200, mdblist::ratings(core, *kind == "show", id).unwrap_or(Value::Null)));
            }
            ["integrations"] => return Some((200, integrations_status(core))),
            ["integrations", name, action] => {
                let Some(service) = crate::integrations::Service::parse(*name) else { return Some((404, json!({ "error": "Unknown service." }))); };
                if *method != tiny_http::Method::Post {
                    return Some((405, json!({ "error": "POST is needed" })));
                }
                let Some(b) = body else { return Some((400, json!({ "error": "an action needs a JSON body" }))); };
                if serde_json::from_slice::<Value>(b).ok().is_none_or(|v| !v.is_object()) {
                    return Some((400, json!({ "error": "expected a JSON object" })));
                }
                return Some(self.integration_action(core, service, action, Some(b)));
            }
            ["card-art", kind @ ("movie" | "show"), id] => {
                return Some(match id.parse::<i64>() {
                    Ok(id) if id > 0 => (200, card_artwork(core, *kind == "show", id)),
                    _ => (400, json!({ "error": "bad id" })),
                })
            }
            ["anime", "known"] => return Some((200, core.anime.known_scores())),
            ["anime", "scores"] => {
                let asked: Vec<String> = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).and_then(|v| serde_json::from_value(v["titles"].clone()).ok()).unwrap_or_default();
                return Some((200, core.anime.scores(&asked)));
            }
            // What AniList adds to an anime's page (anime/page.rs); `{}` for what isn't one.
            ["anime", kind @ ("movie" | "show"), id] => {
                let (show, id) = (*kind == "show", id.parse::<i64>().unwrap_or(0));
                return Some((200, if id >= MADE_UP { json!({}) } else { core.anime.page(show, id, || tmdb(core, &format!("{}/{id}", if show { "tv" } else { "movie" }), if show { SHOW_QUERY } else { FILM_QUERY })) }));
            }
            ["scores", "known"] => return Some((200, json!(*scores_known::all(&self.dir)))),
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
            ["search", "people"] => return Some((200, find::people(core, query.get("q").map(String::as_str).unwrap_or("")))),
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
            ["phone-form", action] => return Some(self.phone_form.action(self.core.get().unwrap_or(&std::sync::Weak::new()), action)),
            ["free"] => {
                let asked = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or_default();
                for (setting, on) in core.link.synced(|s| crate::free::changes(s, &asked)) {
                    if let Err(e) = core.link.put_record("st", setting, json!(on)) { return Some((400, json!({ "error": e }))); }
                }
                // Before the account has been read, nobody knows that there's nothing in it.
                let others = other_sources(core) || (core.link.has_account() && !core.link.read_since_sign_in());
                return Some((200, core.link.synced(|s| crate::free::answer(s, others))));
            }
            ["free", "now"] => return Some((200, crate::free::now())),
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
                let key = query.get("k").map(String::as_str).unwrap_or("");
                let introdb = query.get("introdb").is_none_or(|v| v.as_str() != "0");
                return Some((200, self.live_ranges(core, key, introdb)))
            }
            ["skips", "prints"] => return Some(self.ingest_prints(core, body)),
            // Resolve the receiving device's own copy before releasing a single-stream provider.
            ["devices", "resolve"] if core.link.in_app() => {
                let item = body.and_then(|b| serde_json::from_slice::<crate::CastItem>(b).ok());
                // Any other copy by its key: a file of the home server's, an add-on's.
                let other = || body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).and_then(|v| v["key"].as_str().filter(|k| !k.starts_with("live|")).map(str::to_string));
                let known = item.is_none().then(other).flatten();
                if let Some(key) = known { return Some((200, json!({ "ready": self.known_key(core, &key) }))); }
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
                        .and_then(|key| self.live.category(core, key))
                } else {
                    None
                };
                return Some((200, json!({"ready":ready,"category":category})));
            }
            // What is going on in the background, and whether this device is still getting its library (jobs.rs).
            ["syncing"] => return Some((200, json!({"jobs": crate::jobs::list(Duration::from_millis(1200)), "settling": self.settling(core), "late": self.late.load(Ordering::SeqCst), "bare": bare(core)}))),
            // The home server from somewhere else: how it is reached.
            ["away"] => return Some((200, json!({ "lines": crate::away::state() }))),
            ["devices"] => {
                // This device's own TV receivers, then the account's devices.
                let mut rows = core.lan.devices();
                if let Some(all) = rows.as_array_mut() {
                    all.extend(core.tv.rows());
                    all.extend(crate::tv::of_the_server(core)["rows"].as_array().cloned().unwrap_or_default());
                }
                return Some((200, rows));
            }
            // The address any other screen here can open, and the screens that did: this computer's, or its home server's.
            ["screens"] => return Some((200, if core.link.in_app() && crate::screen_page().is_none() { crate::tv::of_the_server(core) } else { core.tv.shared() })),
            // Who is using each playlist, over every device of the account (logins.rs).
            ["faults"] => return Some((200, crate::faults::list(core))),
            ["canary"] => return Some((200, core.link.synced(|s| s.settings.get(CANARY).cloned()).unwrap_or(Value::Null))),
            ["logins"] => return Some((200, crate::logins::view(core))),
            ["logins", "use"] => return Some(crate::logins::used(core, body)),
            ["logins", "ask"] => return Some((200, crate::logins::asked(core, query.get("k").map(String::as_str).unwrap_or(""), query.get("refused").and_then(|s| s.parse().ok())))),
            ["logins", "stop"] => return Some(crate::logins::stop(core, body)),
            ["pass"] => {
                let key = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).and_then(|v| v["k"].as_str().map(str::to_string)).unwrap_or_default();
                return Some(match crate::pass::open(core, &key) {
                    Some(path) => (200, json!({ "path": path })),
                    None => (404, json!({ "error": "not passed on" })),
                });
            }
            ["logins", "claim"] => return Some(crate::logins::claimed(core, body)),
            ["logins", "reserve"] => return Some(crate::logins::reserved(core, body)),
            ["logins", "release"] => return Some(crate::logins::released(core, body)),
            ["logins", "bind"] => return Some(crate::logins::bound(core, body)),
            // Several panes on this device (multiview.rs): GET reads cached accounts and local rows; POST claims panes.
            ["multiview"] => {
                return Some(match body {
                    Some(b) => multiview_claim(Some(b), |session, max, panes| crate::multiview::claim(core, session, max, panes)),
                    None => multiview_capacity(query, |max| crate::multiview::capacity(core, max)),
                });
            }
            ["multiview", "end"] => return Some(multiview_end(body, |session| crate::multiview::release(core, session))),
            ["devices", id, "command"] => {
                return Some(
                    match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                        Some(mut c) if c["type"].is_string() => {
                            if c["type"] == "release" { c["by"] = crate::logins::by(core); }
                            if let Some(theirs) = id.strip_prefix(crate::tv::VIA) {
                                let path = format!("/api/devices/{}/command", crate::search::enc(theirs));
                                match crate::logins::manage(core, &path, Some(&c), Duration::from_secs(12)) {
                                    Some(v) => (200, v),
                                    None => (200, json!({ "sent": false, "error": "The computer that shows it doesn’t answer." })),
                                }
                            } else if let Some(answer) = core.tv.command(id, &c) {
                                answer
                            } else if crate::typing::send(core, id, &c) {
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
        let now = matches!(parts, ["title", ..]) && query.contains_key("now");
        if body.is_none() && !now && self.settling(core) {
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
                let listed = if parts[0] == "watching" { Vec::new() } else { self.watchlisted(core, &ix) };
                let activity = self.activity_of(core, &ix, policy, Some(&listed));
                let watching = self.visible_watching(core, &activity);
                self.warm.observe(&watching, true);
                if parts[0] == "watching" {
                    (200, Value::Array(watching))
                } else {
                    let mine = owned_snapshot(core);
                    let watched = self.watched_of(&self.positions(core), &ix, &mine);
                    let cards = mine
                        .iter()
                        .zip(watched.iter())
                        .map(|(o, watched)| {
                            let mut card = o.card.clone();
                            if *watched { card["watched"] = json!(true); }
                            card
                        })
                        .collect::<Vec<_>>();
                    self.warm.observe(&cards, false);
                    let watchlist = self.watchlist(core, &ix, &activity);
                    // Move the arrays into the response: json!() would deep-clone every card again.
                    let mut out = serde_json::Map::with_capacity(3);
                    out.insert("watching".into(), Value::Array(watching));
                    out.insert("owned".into(), Value::Array(cards));
                    out.insert("watchlist".into(), Value::Array(watchlist));
                    out.insert("profile".into(), json!(core.link.profile()));
                    (200, Value::Object(out))
                }
            }
            ["search"] => (
                200,
                search(core, &ix, query.get("q").map(String::as_str).unwrap_or("")),
            ),
            ["search", "all"] => {
                let q = query.get("q").map(String::as_str).unwrap_or("");
                (200, find::all(core, search(core, &ix, q), q))
            }
            ["search", "titles"] => (200, find::titles(core, &ix, query.get("q").map(String::as_str).unwrap_or(""))),
            ["search", "named"] => (200, find::named(core, &ix, query.get("q").map(String::as_str).unwrap_or(""))),
            ["title", kind @ ("movie" | "show"), id] => match id.parse::<i64>() {
                Ok(id) => {
                    let mut page = self.title(core, &ix, *kind == "show", id, policy, !now);
                    // The library isn't whole yet, so what it lacks may only be on its way.
                    if now && self.settling(core) && !page["coming"].as_array().is_some_and(|c| c.iter().any(|w| w == "files")) {
                        page["coming"].as_array_mut().unwrap().push(json!("files"));
                    }
                    (200, page)
                }
                Err(_) => (400, json!({ "error": "bad id" })),
            },
            ["season", id, n] => (200, season(core, id, n)),
            ["scores", imdb] => (200, scores(core, imdb)),
            ["probe"] => match query.get("k").map(String::as_str) {
                Some(key) => {
                    let ask = Ask::of(query, Duration::from_secs(4));
                    if let Some(v) = self.probe(core, &ix, key, ask, Player::Near(None)) {
                        (200, v)
                    } else if matches!(ask, Ask::Play) {
                        match crate::logins::holder_for(core, key, None) {
                            Some(holder) => (409, json!({ "error": "in use", "holder": holder })),
                            None => (404, json!({ "error": "can't open that" })),
                        }
                    } else {
                        (404, json!({ "error": "can't open that" }))
                    }
                }
                None => (404, json!({ "error": "can't open that" })),
            },
            ["sources", kind @ ("movie" | "show"), id] => match id.parse::<i64>() {
                Ok(id) => {
                    self.ensure_local_title(core, *kind == "show", id);
                    let n = |k: &str| query.get(k).and_then(|v| v.parse::<i64>().ok());
                    let at = n("s").zip(n("e"));
                    let mut v = self.sources(
                        core,
                        &ix,
                        *kind == "show",
                        id,
                        at,
                        query.get("torrents").is_some_and(|t| t == "1"),
                        query.get("addons").is_some_and(|t| t == "1"),
                        policy,
                        &self.debrid,
                        &self.titles,
                    );
                    for row in v["sources"].as_array_mut().into_iter().flatten() {
                        if let Some(note) = row["key"].as_str().and_then(sources::torrent_note) {
                            row["note"] = json!(note);
                        }
                    }
                    (200, v)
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
                    // Said in words, which the page shows: a refusal's own don't reach it.
                    Err(e) => (200, json!({ "error": e })),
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
                Some(l) if l.remove(id) => { downloads::changed(core); (200, json!({ "ok": true })) }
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
            ["watched"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.mark_watched(core, &ix, &v) {
                    Ok(n) => (200, json!({ "marked": n })),
                    Err(e) => (400, json!({ "error": e })),
                },
                None => (400, json!({ "error": "expected {show, tmdb, watched}" })),
            },
            ["position"] => match body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
                Some(v) => match self.save_position(core, &ix, &v) {
                    Ok(()) => (200, json!({ "ok": true })),
                    Err(e) => (400, json!({ "error": e })),
                },
                None => (400, json!({ "error": "expected {key, p, d}" })),
            },
            _ => return None,
        };
        // Whose watching is in it, for a device that borrows the page.
        if matches!(parts, ["title", ..] | ["season", ..]) && response.1.is_object() {
            response.1["profile"] = json!(core.link.profile());
        }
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

    // ---- add-ons, debrid, subtitles, imports (plus) ----------------------------------------------------------------

    /// The add-on status with every movie or series catalog row and whether it is shown.
    fn addon_status(&self, core: &Core) -> Value {
        let mut v = self.addons.status(core);
        v["catalogs"] = serde_json::to_value(self.addons.catalogs(core)).unwrap_or_else(|_| json!([]));
        v
    }

    /// Loads a local title's metadata when its stored copy has no external id to ask an add-on with yet.
    fn ensure_local_title(&self, core: &Core, show: bool, id: i64) {
        if id < ext_titles::LOCAL_BASE { return; }
        let needs = match self.titles.stream_ref(show, id) {
            Some((_, imdb)) => imdb.is_none(),
            None => true,
        };
        if needs {
            self.addons.load_title(core, &self.titles, show, id);
        }
    }

    /// A local show's episodes from its stored metadata, each playable from the add-ons as any other episode row is.
    fn local_episodes(&self, id: i64, positions: &serde_json::Map<String, Value>, policy: SourcePolicy) -> Vec<Value> {
        let known = addons::positions_of(positions, true, id);
        self.titles.episodes(id).into_iter().filter_map(|e| {
            let s = e["season"].as_i64()?;
            let n = e["episode"].as_i64()?;
            let had = known.get(&Some((s, n)));
            let key = had.map(|(k, _)| k.clone()).unwrap_or_else(|| addons::Key::any(true, id, Some((s, n)), policy));
            Some(json!({ "season": s, "episode": n, "label": format!("S{s} E{n}"), "name": e["name"].clone(),
                "origin": key.origin(), "overview": e["overview"].as_str().filter(|o| !o.trim().is_empty()),
                "still": e["still"].clone(), "url": "", "mediaKey": key.text(), "position": had.map(|(_, p)| p) }))
        }).collect()
    }

    /// What one media key is for an add-on subtitle request: its kind, Stremio video id, and a torrent's hash and size.
    fn subtitle_target(&self, core: &Core, key: &str) -> Option<(bool, String, Option<String>, Option<u64>)> {
        let (show, tmdb, at, hash, size) = if let Some(k) = addons::Key::parse(key) {
            let hash = k.torrent().then(|| k.hash().0.to_string()).filter(|h| !h.is_empty());
            let opened = self.opened_torrents.lock().unwrap().get(key).and_then(|t| t.size);
            let size = opened.or_else(|| self.torrents.lock().unwrap().get(key).and_then(|t| t.size));
            (k.show, k.tmdb, k.at, hash, size)
        } else if let Some(id) = key.strip_prefix("own:") {
            let files = media_files(core);
            let f = files.iter().find(|f| f.id == id)?;
            let show = f.kind == "episode";
            let tmdb = f.tmdb?;
            let at = if show {
                Some((i64::from(f.season?), i64::from(f.episode?)))
            } else {
                None
            };
            (show, tmdb, at, None, Some(f.size))
        } else {
            let mut parts = key.splitn(3, '|');
            let (kind, uid, rest) = (parts.next()?, parts.next()?, parts.next()?);
            let ix = self.index()?;
            let li = ix.logins.iter().position(|l| l.uid == uid)?;
            match kind {
                "movie" => (false, ix.film_of(li, rest)?, None, None, None),
                "ep" => {
                    let (series, _) = rest.split_once('/')?;
                    let (tmdb, _, _) = ix.show_of(li, series)?;
                    let tmdb = tmdb?;
                    let eps = self.provider_episodes_cached(ix.as_ref(), li, series, &serde_json::Map::new());
                    let e = eps.iter().find(|e| e["mediaKey"].as_str() == Some(key))?;
                    (true, tmdb, Some((e["season"].as_i64()?, e["episode"].as_i64()?)), None, None)
                }
                _ => return None,
            }
        };
        let id = if tmdb >= ext_titles::LOCAL_BASE {
            self.titles.stream_ref(show, tmdb)?.0
        } else {
            details(core, show, tmdb)?.get("imdb")?.as_str()?.to_string()
        };
        let video = match (show, at) {
            (false, _) => id,
            (true, Some((s, e))) => format!("{id}:{s}:{e}"),
            (true, None) => return None,
        };
        Some((show, video, hash, size))
    }

    fn subtitle_offers_route(&self, core: &Core, query: &HashMap<String, String>) -> (u16, Value) {
        let k = query.get("k").map(String::as_str).unwrap_or("");
        if k.is_empty() {
            return (400, json!({ "error": "Expected a playing item." }));
        }
        // Asking is only ever for manifests that declare subtitles, and none installed means no metadata or manifest request.
        let declares = self.addons.manifests(core).iter().any(|(_, m)| m.resources.iter().any(|r| r.name() == "subtitles"));
        if !declares {
            return (200, json!({ "offers": [], "silent": [] }));
        }
        let Some((show, video, hash, size)) = self.subtitle_target(core, k) else {
            return (200, json!({ "offers": [], "silent": [] }));
        };
        let (offers, silent) = self.subtitle_addons.offers(core, &self.addons, show, &video, hash.as_deref(), size);
        {
            let mut held = self.addon_offers.lock().unwrap();
            held.retain(|(_, _, _, at)| at.elapsed() < Duration::from_secs(150));
            if held.len() > 500 { held.drain(..100); }
            for o in &offers {
                held.push((o.id.clone(), o.language.clone(), o.name.clone(), Instant::now()));
            }
        }
        let rows: Vec<Value> = offers.iter().map(|o| json!({ "id": o.id, "language": o.language, "name": o.name, "addon": o.addon })).collect();
        (200, json!({ "offers": rows, "silent": silent }))
    }

    fn subtitle_addon_get(&self, core: &Core, body: &[u8]) -> (u16, Value) {
        let Some(v) = serde_json::from_slice::<Value>(body).ok().filter(Value::is_object) else {
            return (400, json!({ "error": "Expected {k, offer}." }));
        };
        let offer = v["offer"].as_str().map(str::trim).unwrap_or("");
        if offer.is_empty() {
            return (400, json!({ "error": "Expected {k, offer}." }));
        }
        match self.subtitle_addons.fetch(core, offer) {
            Ok(cues) => {
                let held = self.addon_offers.lock().unwrap();
                let (language, name) = held.iter().find(|(id, _, _, _)| id == offer)
                    .map(|(_, language, name, _)| (language.clone(), name.clone())).unwrap_or_default();
                drop(held);
                let meta = json!({ "file": 0, "language": language, "name": name, "exact": false, "hearing": false,
                    "forced": false, "made": "", "here": false });
                (200, json!({ "track": { "meta": meta, "cues": cues } }))
            }
            Err(e) => (200, json!({ "error": e })),
        }
    }

    fn debrid_route(&self, core: &Core, action: &str, body: &[u8]) -> (u16, Value) {
        let Some(v) = serde_json::from_slice::<Value>(body).ok().filter(Value::is_object) else {
            return (400, json!({ "error": "Expected a debrid request." }));
        };
        let Some(service) = debrid::Service::parse(v["service"].as_str().unwrap_or("")) else {
            return (400, json!({ "error": "Choose TorBox, Premiumize or Real-Debrid." }));
        };
        let done = if action == "set" {
            let key = v["key"].as_str().unwrap_or("");
            self.debrid.set(core, service, key).map(|status| {
                // Save was through put_record; share the committed setting and tell the app.
                if let Some(setting) = core.link.synced(|s| s.settings.get("debrid").cloned()) {
                    let _ = core.link.put_and_share("st", "debrid", setting, |r| core.lan.share(r));
                }
                status
            })
        } else {
            self.debrid.remove(core, service)
        };
        match done {
            Ok(status) => {
                let _ = core.lan.tell_all(json!({ "type": "settingsChanged", "what": "debrid" }));
                (200, status)
            }
            Err(e) => (400, json!({ "error": e })),
        }
    }

    fn import_preview_json(core: &Core, body: &[u8]) -> (u16, Value) {
        let Some(v) = serde_json::from_slice::<Value>(body).ok().filter(Value::is_object) else {
            return (400, json!({ "error": "Expected an import request." }));
        };
        match import::preview(core, &v) {
            Ok(p) => (200, preview_json(&p)),
            Err(e) => (400, json!({ "error": e })),
        }
    }

    fn import_file(&self, core: &Core, source: &str, bytes: &[u8], include_secrets: bool, targets: Value) -> (u16, Value) {
        let done = match source {
            "nuvio" => import::nuvio::plan(core, bytes, &targets, include_secrets),
            "tivimate" => import::tivimate::tivimate_preview(bytes),
            _ => Err("Choose a file to import.".into()),
        };
        match done {
            Ok(p) => (200, preview_json(&p)),
            Err(e) => (400, json!({ "error": e })),
        }
    }

    /// POST /api/import/file?source=nuvio|tivimate: raw bytes up to 64 MiB, read here before the API's 256 KiB limit.
    pub fn import_upload(&self, mut request: tiny_http::Request, query: HashMap<String, String>) -> bool {
        let mut body = Vec::new();
        let read = std::io::Read::read_to_end(&mut std::io::Read::take(request.as_reader(), (64 << 20) + 1), &mut body);
        let (code, v) = if read.is_err() {
            (400, json!({ "error": "That upload broke off." }))
        } else if body.len() > 64 << 20 {
            (400, json!({ "error": "That file is too large." }))
        } else if let Some(core) = self.core.get().and_then(std::sync::Weak::upgrade) {
            let source = query.get("source").map(String::as_str).unwrap_or("");
            let include = query.get("includeSecrets").is_some_and(|v| v == "1" || v == "true");
            let targets = query.get("targets").and_then(|t| serde_json::from_str::<Value>(t).ok()).unwrap_or(Value::Null);
            self.import_file(&core, source, &body, include, targets)
        } else {
            (400, json!({ "error": "This isn't ready yet." }))
        };
        let mut reply = crate::json_response(v).with_status_code(code);
        if let Ok(h) = tiny_http::Header::from_bytes("Access-Control-Allow-Origin", "*") {
            reply = reply.with_header(h);
        }
        let _ = request.respond(reply);
        true
    }

    /// The new routes, answered before the catalogue index or the home cache can hold them up.
    pub(super) fn plus_routes(&self, core: &Core, parts: &[&str], query: &HashMap<String, String>, body: Option<&[u8]>) -> Option<(u16, Value)> {
        match parts {
            ["debrid"] if body.is_none() => Some((200, self.debrid.status(core))),
            ["debrid", action @ ("set" | "remove")] if body.is_some() => Some(self.debrid_route(core, action, body.unwrap_or(&[]))),
            ["debrid", _] => Some((404, json!({ "error": "no such API" }))),
            ["import", "preview"] if body.is_some() => Some(Self::import_preview_json(core, body.unwrap_or(&[]))),
            ["import", "apply"] if body.is_some() => Some(match plan_id(body.unwrap_or(&[])) {
                Some(plan) => {
                    let sink = ApiSink { core };
                    match import::apply(core, &plan, &sink) {
                        Ok(report) => (200, serde_json::to_value(report).unwrap_or(Value::Null)),
                        Err(e) => (400, json!({ "error": e })),
                    }
                }
                None => (400, json!({ "error": "Expected {plan}." })),
            }),
            ["import", "cancel"] if body.is_some() => Some(match plan_id(body.unwrap_or(&[])) {
                Some(plan) => {
                    import::cancel(&plan);
                    (200, json!({ "ok": true }))
                }
                None => (400, json!({ "error": "Expected {plan}." })),
            }),
            ["import", "file"] => Some(match body {
                Some(bytes) => {
                    let source = query.get("source").map(String::as_str).unwrap_or("");
                    let include = query.get("includeSecrets").is_some_and(|v| v == "1" || v == "true");
                    let targets = query.get("targets").and_then(|t| serde_json::from_str::<Value>(t).ok()).unwrap_or(Value::Null);
                    self.import_file(core, source, bytes, include, targets)
                }
                None => (400, json!({ "error": "Choose a file to import." })),
            }),
            ["import", _] => Some((404, json!({ "error": "no such API" }))),
            ["subtitles", "addons"] if body.is_none() => Some(self.subtitle_offers_route(core, query)),
            ["subtitles", "addons", "get"] if body.is_some() => Some(self.subtitle_addon_get(core, body.unwrap_or(&[]))),
            ["subtitles", "addons", ..] => Some((404, json!({ "error": "no such API" }))),
            _ => None,
        }
    }

    // ---- playback -----------------------------------------------------------------------------------------------

    /// The figures for a torrent that is playing, by the key's hash and the file `play` chose for it.
    fn torrent_stats(&self, core: &Core, query: &HashMap<String, String>) -> Value {
        let key = query.get("k").map(String::as_str).unwrap_or("");
        let Some(title) = addons::Key::parse(key) else { return json!({ "found": false }) };
        let mut known = self.opened_torrents.lock().unwrap().get(key).cloned();
        if known.is_none() { known = self.torrents.lock().unwrap().get(key).cloned(); }
        // An add-on's key is asked about only after it fell back to a torrent.
        if !title.torrent() && known.is_none() { return json!({ "found": false }); }
        let (key_hash, _) = title.hash();
        if known.is_none() && title.torrent() && !key_hash.is_empty() {
            known = self.opened_torrents.lock().unwrap().values().find(|t| t.hash.eq_ignore_ascii_case(key_hash)).cloned();
            if known.is_none() { known = self.torrents.lock().unwrap().values().find(|t| t.hash.eq_ignore_ascii_case(key_hash)).cloned(); }
        }
        // The hash it opened as wins: a .torrent release's key hash can be short, and after.<old> may open another torrent.
        let (link, name, hash) = match known {
            Some(t) => {
                let hash = if t.hash.is_empty() { key_hash.to_string() } else { t.hash };
                let link = if t.link.is_empty() { format!("magnet:?xt=urn:btih:{hash}") } else { t.link };
                (link, t.name, hash)
            }
            None => (format!("magnet:?xt=urn:btih:{key_hash}"), String::new(), key_hash.to_string()),
        };
        if hash.is_empty() { return json!({ "found": false }); }
        let (s, e) = title.at.filter(|(s, _)| *s > 0).unwrap_or((0, 0));
        let (s, e) = (s.clamp(0, i64::from(u32::MAX)) as u32, e.clamp(0, i64::from(u32::MAX)) as u32);
        let mut v = core.search.torrent_stats(&link, s, e, &hash);
        if v["found"] == true {
            let from_core = v["name"].as_str().filter(|n| !n.is_empty()).map(String::from);
            let release = (!name.is_empty()).then_some(name).or(from_core);
            if let Some(name) = release { v["name"] = json!(name); }
        }
        v
    }

    pub fn jellyfin_image(&self, core: &Core, request: tiny_http::Request, id: &str, kind: &str) {
        self.servers.image(core, request, id, kind, Some(media_servers::Kind::Jellyfin.prefix()));
    }

    /// An image of any media server kind, under /img/servers/<kind>/<id>/<Primary|Backdrop>.
    pub fn server_image(&self, core: &Core, request: tiny_http::Request, id: &str, kind: &str) {
        self.servers.image(core, request, id, kind, None);
    }

    /// The add-on's direct link for a key; once it plays that way, an old torrent fallback is forgotten.
    fn addon_link(&self, core: &Core, key: &str) -> Option<(String, Vec<(String, String)>)> {
        let link = self.addons.link(core, key)?;
        self.forget_torrent(core, key);
        Some(link)
    }

    /// Where a media key's file is: a provider URL with the playlist's user agent, or a file on this PC.
    fn source(&self, core: &Core, ix: &Index, key: &str) -> Option<(String, Option<String>)> {
        if let Some(id) = key.strip_prefix("own:") {
            if self.servers.contains(core, id) {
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
        if key.starts_with("tor|") {
            return self.torrent_url(core, key, "127.0.0.1").map(|u| (u, None));
        }
        if key.starts_with("past|") {
            return live_pages::past(core, key);
        }
        if key.starts_with("add|") {
            let Some((url, headers)) = self.addon_link(core, key) else { return self.torrent_instead(core, key, "127.0.0.1").map(|u| (u, None)) };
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
                let copy = ix.films(ix.film_of(li, rest)?).into_iter().find(|c| c.login == li && c.stream == rest)?;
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
                let episodes = self.series_info(core, ix, li, series, false)?;
                let ext = &episodes.iter().find(|e| &*e.id == id)?.ext;
                Some((
                    format!("{}/series/{}/{}/{id}.{ext}", l.url, l.user, l.pass),
                    agent,
                ))
            }
            _ => None,
        }
    }

    /// Idle detection work: while nothing is playing, fingerprint head/tail audio for every episode of
    /// the shows on the watchlist so ranges are ready before anyone presses play.
    /// One episode at a time, only when the provider reports no stream open (its one connection is
    /// never contended), and prints are cached so each episode costs this once.
    fn idle_skips(self: &Arc<Self>, core: &Arc<Core>) {
        if !reading_time(core) {
            return;
        }
        // Looking costs too: it reads the saved prints of every episode of those shows and asks the provider whether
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
            let mut rest = Some(Duration::from_secs(600));
            // The home server reads for every device, or with none the keeper (home.rs): an app only where it is that.
            let served = core.link.in_app() && (crate::logins::served(&core) || crate::home::another_reads(&core));
            if served {
                rest = Some(Duration::from_secs(60));
            }
            if !served && api.idle_files(&core) { rest = None; }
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

    /// Reads what files are, for the pages they'll be on: those a page has asked for, then every copy of the films on the
    /// watchlist and of those being watched. (A playlist tells it of nearly all episodes by itself.) One after another in one
    /// go, as the provider counts them together. Whether any was read.
    fn idle_files(&self, core: &Core) -> bool {
        let Some(ix) = self.index() else { return false };
        let mut keys = std::mem::take(&mut *self.wanted_files.lock().unwrap());
        let mut films: Vec<i64> = self.watchlisted(core, &ix).into_iter().filter(|&(show, _)| !show).map(|(_, id)| id).collect();
        films.extend(self.positions(core).iter().filter(|(k, v)| k.starts_with("movie|") && meaningful(v) && !finished(v)).filter_map(|(k, _)| {
            let mut parts = k.splitn(3, '|').skip(1);
            let (uid, stream) = (parts.next()?, parts.next()?);
            ix.film_of(ix.logins.iter().position(|l| l.uid == uid)?, stream)
        }));
        for id in films {
            keys.extend(ix.films(id).into_iter().take(12).map(|c| format!("movie|{}|{}", ix.logins[c.login].uid, c.stream)));
        }
        let mut seen = HashSet::new();
        keys.retain(|k| seen.insert(k.clone()));
        let (mut read, mut missed) = (0, 0);
        for key in &keys {
            if !reading_time(core) || missed >= 3 || read >= 60 { break; }
            if self.file_known(key).is_some() || self.idle_dead.lock().unwrap().contains_key(key) { continue; }
            if self.probe_here(core, &ix, key, Duration::ZERO).is_some() {
                read += 1;
            } else {
                missed += 1;
                // Refused as someone came back is no fault of the file's.
                if reading_time(core) { self.idle_dead.lock().unwrap().insert(key.clone(), Instant::now()); }
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        // What a page asked for and wasn't reached is still wanted.
        let left: Vec<String> = keys.into_iter().filter(|k| self.file_known(k).is_none()).take(300).collect();
        *self.wanted_files.lock().unwrap() = left;
        if read > 0 { eprintln!("api: read what {read} files are, with nobody about"); }
        read > 0
    }

    /// The shows on the watchlist, every one, and no others.
    fn idle_targets(&self, core: &Core) -> Vec<i64> {
        let Some(ix) = self.index() else {
            return Vec::new();
        };
        // Those watched lately first: their next episodes are about to play.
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
        let mut ids: Vec<i64> = self.watchlisted(core, &ix).into_iter().filter(|&(show, _)| show).map(|(_, id)| id).collect();
        ids.sort_by_key(|id| by_recency.iter().find(|(x, _)| x == id).map_or(0, |&(_, t)| -t));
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
        let Some(ix) = self.index() else { return IdleShow::Nothing };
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
        let Some(probe) = self.probe(core, ix, key, Ask::Idle, Player::Near(None)) else {
            return if reading_time(core) { dead() } else { None };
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
        let local = self.skips.lock().unwrap().get(key).and_then(|v| serde_json::from_str::<Value>(v.get()).ok());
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
    fn live_ranges(&self, core: &Core, key: &str, introdb: bool) -> Value {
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
        drop(partial);
        // IntroDB only fills an absent intro on a playing playlist item, never an own file or our own marker.
        if introdb && ranges["intro"].is_null() {
            if let Some((show, tmdb, season, episode)) = self.intro_target(key) {
                let d = self.titles.details(show, tmdb)
                    .or_else(|| details_here(core, show, tmdb).then(|| details(core, show, tmdb)).flatten());
                if let Some(imdb) = d.as_ref().and_then(|d| d["imdb"].as_str()).filter(|s| !s.is_empty()) {
                    if let Some(range) = self.lookup(core, key, imdb, show, season, episode) {
                        ranges["intro"] = json!(range);
                    }
                }
            }
        }
        ranges
    }

    /// The TMDB identity of a playing playlist film, for fallbacks that need an IMDb id.
    fn intro_target(&self, key: &str) -> Option<(bool, i64, Option<i64>, Option<i64>)> {
        let mut parts = key.splitn(3, '|');
        let (kind, uid, rest) = (parts.next()?, parts.next()?, parts.next()?);
        if kind != "movie" {
            // IntroDB indexes episodes by TVDB aired order; a playlist's season/episode numbering isn't known to agree.
            return None;
        }
        let ix = self.index()?;
        let login = ix.logins.iter().position(|l| l.uid == uid)?;
        Some((false, ix.film_of(login, rest)?, None, None))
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
            let local = m.get(key).and_then(|v| serde_json::from_str::<Value>(v.get()).ok());
            let existing = match (local, remote.as_ref()) {
                (Some(l), Some(r)) => {
                    Some(crate::link::merge_skips_values(Some(&l), Some("1"), r, "0"))
                }
                (Some(l), None) => Some(l),
                (None, Some(r)) => Some(r.clone()),
                (None, None) => None,
            };
            let merged =
                crate::link::merge_skips_values(existing.as_ref(), Some("0"), &incoming, "1");
            if existing.as_ref() == Some(&merged) {
                return;
            }
            if let Ok(text) = serde_json::value::to_raw_value(&merged) { m.insert(key.to_string(), text); }
            let tmp = self.dir.join("skips.json.tmp");
            if serde_json::to_vec(&*m)
                .is_ok_and(|b| std::fs::write(&tmp, b).is_ok())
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

    /// Records this core for whoever reaches it without an `Arc`, before the server takes requests.
    pub(crate) fn hold(&self, core: &Arc<Core>) {
        let _ = self.core.set(Arc::downgrade(core));
        if let Some(port) = core.listen.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok()) {
            addons::hold_core_port(port);
        }
        addons::hold_core_port(core.link.share_port());
        core.lan.hold(core);
    }

    /// The core this belongs to, for a thread of its own.
    pub(crate) fn core(&self) -> Option<Arc<Core>> {
        self.core.get()?.upgrade()
    }

    /// Nudges the history sync worker; it scans only and does nothing without a connected service.
    fn trigger_history(&self, why: &str) {
        if let Some(core) = self.core() {
            crate::integrations::trigger(&core, why);
        }
    }

    /// One settings action for Trakt or Simkl on the active profile.
    fn integration_action(&self, core: &Core, service: crate::integrations::Service, action: &str, body: Option<&[u8]>) -> (u16, Value) {
        use crate::integrations::{state, simkl, trakt};
        let profile = core.link.profile();
        let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(json!({}));
        let result: Result<Value, String> = (|| match action {
            "start" => match service {
                crate::integrations::Service::Trakt => {
                    let arc = self.core().ok_or("Trakt sign-in needs the running core.")?;
                    trakt::device_start(&arc, &profile)
                }
                crate::integrations::Service::Simkl => {
                    let client_id = simkl::client_id()?;
                    let auth = simkl::device_start(client_id)?;
                    let expires_at = now_ms().saturating_add(i64::try_from(auth.expires_in).unwrap_or(900).saturating_mul(1000));
                    let _gate = simkl_sign_in_gate();
                    SIMKL_PENDING.lock().unwrap_or_else(|e| e.into_inner()).insert(profile.clone(), PendingSimkl {
                        device_code: auth.device_code, user_code: auth.user_code.clone(), expires_at,
                    });
                    Ok(json!({ "code": auth.user_code, "url": auth.verification_uri_complete, "interval": auth.interval, "expiresAt": expires_at }))
                }
            },
            "poll" => match service {
                crate::integrations::Service::Trakt => {
                    let arc = self.core().ok_or("Trakt sign-in needs the running core.")?;
                    trakt::device_poll(&arc, &profile)
                }
                crate::integrations::Service::Simkl => {
                    let client_id = simkl::client_id()?;
                    let (code, user_code, expires_at) = {
                        let all = SIMKL_PENDING.lock().unwrap_or_else(|e| e.into_inner());
                        let p = all.get(&profile).ok_or("No Simkl sign-in is waiting.")?;
                        (p.device_code.clone(), p.user_code.clone(), p.expires_at)
                    };
                    if now_ms() >= expires_at {
                        cancel_simkl_pending(&profile);
                        return Err("That Simkl code has expired; start again.".into());
                    }
                    match simkl::device_poll(client_id, &code, now_ms())? {
                        simkl::DevicePoll::Ready(tokens) => {
                            let conn = complete_simkl_sign_in(&profile, &code, || simkl::connect(&core.link, &profile, &tokens, client_id))?;
                            Ok(json!({ "state": "connected", "user": conn.user }))
                        }
                        simkl::DevicePoll::Pending | simkl::DevicePoll::SlowDown => Ok(json!({ "state": "pending", "code": user_code })),
                        simkl::DevicePoll::Expired => {
                            cancel_simkl_pending(&profile);
                            Err("That Simkl code has expired; start again.".into())
                        }
                    }
                }
            },
            "cancel" => {
                match service {
                    crate::integrations::Service::Trakt => trakt::cancel(&profile),
                    crate::integrations::Service::Simkl => cancel_simkl_pending(&profile),
                }
                Ok(json!({ "ok": true }))
            }
            "disconnect" => {
                match service {
                    crate::integrations::Service::Trakt => {
                        crate::integrations::disconnect_link(&core.link, service, &profile)?;
                        trakt::cancel(&profile);
                    }
                    crate::integrations::Service::Simkl => {
                        let _gate = simkl_sign_in_gate();
                        crate::integrations::disconnect_link(&core.link, service, &profile)?;
                        remove_simkl_pending(&profile);
                    }
                }
                Ok(json!({ "ok": true }))
            }
            "sync" => {
                self.trigger_history("manual");
                Ok(json!({ "ok": true }))
            }
            "remove" => {
                if v["confirm"] != true { return Err("Confirm removing it from watch history.".into()); }
                let tmdb = v["tmdb"].as_i64().filter(|id| *id > 0).ok_or("no tmdb")?;
                let show = v["show"] == true;
                let season = v["season"].as_i64().and_then(|n| i32::try_from(n).ok());
                let episode = v["episode"].as_i64().and_then(|n| i32::try_from(n).ok());
                let at_ms = v["at_ms"].as_i64().or_else(|| v["at"].as_i64()).unwrap_or_else(now_ms);
                let play = crate::integrations::Play { tmdb, show, season, episode, at_ms };
                let arc = self.core().ok_or("Removing history needs the running core.")?;
                state::enqueue(&arc, service, &profile, &play, true, true)?;
                Ok(json!({ "ok": true }))
            }
            _ => Err("Unknown watch-history action.".into()),
        })();
        if result.as_ref().is_ok_and(|v| v["state"] == "connected") {
            self.trigger_history("connected");
        }
        match result {
            Ok(v) => (200, v),
            Err(e) => (400, json!({ "error": e })),
        }
    }

    /// The login a playlist of the account plays from.
    pub(crate) fn login_of_playlist(&self, core: &Core, uid: &str) -> Option<String> {
        login_of(core, &format!("live|{uid}|"))
    }

    pub(crate) fn login_of_key(&self, core: &Core, key: &str) -> Option<String> {
        login_of(core, key)
    }

    /// Where the provider has `key`, and what it is asked as. `again`: where that led before has run out.
    pub(crate) fn upstream(&self, core: &Core, key: &str, again: bool) -> Option<(String, String)> {
        if key.starts_with("live|") {
            let agent = core.link.synced(|s| s.playlists.get(key.split('|').nth(1)?).and_then(|p| p["userAgent"].as_str().map(str::to_string)));
            return Some((live::direct(core, key)?, agent.unwrap_or_default()));
        }
        let (input, agent) = self.source(core, &*self.index()?, key)?;
        if again {
            self.redirects.lock().unwrap().remove(&input);
        }
        let login = login_of(core, key);
        Some((self.redirected_counted(core, &input, agent.as_deref(), login.as_deref()), agent.unwrap_or_default()))
    }

    /// Whether cached playlists, catalogue, channels or own files can play `key`; asks no provider and opens nothing.
    pub(crate) fn known_key(&self, core: &Core, key: &str) -> bool {
        if let Some(id) = key.strip_prefix("own:") {
            if self.servers.contains(core, id) {
                return true;
            }
            if core.media.as_ref().is_some_and(|m| m.file(id).is_some()) || core.library.as_ref().is_some_and(|l| l.file(id).is_some()) {
                return true;
            }
            return core.link.in_app() && self.remote_media.contains(core, id);
        }
        if key.starts_with("tor|") {
            return addons::Key::parse(key).is_some();
        }
        if key.starts_with("add|") {
            let Some(k) = addons::Key::parse(key) else { return false };
            return if k.addon == crate::free::ADDON { crate::free::film(k.tmdb).is_some() } else { true };
        }
        if key.starts_with("live|") {
            return self.live.cached(core, key);
        }
        let mut parts = key.splitn(3, '|');
        let (kind, uid, rest) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let Some(ix) = self.index() else { return false };
        let Some(li) = ix.logins.iter().position(|l| l.uid == uid) else { return false };
        match kind {
            "movie" => ix.film_of(li, rest).is_some_and(|id| ix.films(id).iter().any(|c| c.login == li && c.stream.as_str() == rest)),
            "ep" => {
                let Some((series_id, id)) = rest.split_once('/') else { return false };
                if ix.show_of(li, series_id).is_none() {
                    return false;
                }
                let Some(l) = ix.logins.get(li) else { return false };
                let held = self.series.lock().unwrap().get(&format!("{}|{series_id}", l.uid)).cloned();
                let eps = held.or_else(|| {
                    let file = self.series_file(l, series_id);
                    serde_json::from_slice::<Value>(&std::fs::read(file).ok()?).ok().map(|v| (Instant::now(), Arc::new(series::read(&v))))
                });
                eps.is_none_or(|(_, eps)| eps.iter().any(|e| &*e.id == id))
            }
            _ => false,
        }
    }

    /// One of the account's playlists on a login.
    pub(crate) fn playlist_of_login(&self, core: &Core, login: &str) -> Option<String> {
        core.provider.logins().into_iter().find(|(k, ..)| k == login).and_then(|(_, _, uids)| uids.into_iter().next())
    }

    /// The probe answer: the file, or for the player about to open it a 409 naming whoever has the login.
    fn probe_answered(found: Option<Value>, blocked: Option<Value>) -> (u16, Value) {
        match (found, blocked) {
            (Some(v), _) => (200, v),
            (None, Some(holder)) => (409, json!({ "error": "in use", "holder": holder })),
            (None, None) => (404, json!({ "error": "can't open that" })),
        }
    }

    /// GET /api/probe?k=[&play=1], answered from a thread of its own: a page asks for a dozen files at once, and a
    /// playlist's are read one at a time.
    pub fn probe_reply(&self, request: tiny_http::Request, query: &HashMap<String, String>) {
        let by = player(&request);
        let key = query.get("k").cloned().unwrap_or_default();
        // Less than the clients wait themselves (30 s).
        let ask = Ask::of(query, Duration::from_secs(20));
        let core = self.core.get().and_then(std::sync::Weak::upgrade);
        // Most of these wait for their turn: they never use up the places films go out from.
        static ASKING: crate::library::Room = crate::library::Room::new(48);
        crate::library::in_room(&ASKING, request, move |request| {
            let found = core.as_ref().and_then(|core| {
                let ix = core.api.index()?;
                core.api.probe(core, &ix, &key, ask, by.clone())
            });
            let blocked = if found.is_none() && matches!(ask, Ask::Play) {
                core.as_ref().and_then(|core| crate::logins::holder_for(core, &key, Some(&by)))
            } else {
                None
            };
            let (code, body) = Self::probe_answered(found, blocked);
            let mut reply = tiny_http::Response::from_string(body.to_string()).with_status_code(code);
            for (name, value) in [("Content-Type", "application/json; charset=utf-8"), ("Access-Control-Allow-Origin", "*")] {
                reply = reply.with_header(tiny_http::Header::from_bytes(name, value).unwrap());
            }
            let _ = request.respond(reply);
        });
    }

    /// What a file is, as far as it was ever read.
    fn file_known(&self, key: &str) -> Option<Value> {
        if let Some(v) = self.probes.lock().unwrap().get(key) {
            return Some(v.clone());
        }
        let v = self.files.of(key)?;
        self.probes.lock().unwrap().insert(key.to_string(), v.clone());
        Some(v)
    }

    fn file_learned(&self, key: &str, v: Value) {
        self.files.keep(key, &v);
        self.probes.lock().unwrap().insert(key.to_string(), v);
        self.probes_rev.fetch_add(1, Ordering::Relaxed);
    }

    /// Brings what is known of a title's playlist files into `probes`, before a page of them is put together.
    fn recall(&self, ix: &Index, show: bool, id: i64) {
        let found: Vec<(String, Value)> = if show {
            ix.shows(id).iter().flat_map(|c| self.files.below(&format!("ep|{}|{}/", ix.logins[c.login].uid, c.series))).collect()
        } else {
            let keys = ix.films(id).into_iter().map(|c| format!("movie|{}|{}", ix.logins[c.login].uid, c.stream));
            keys.filter_map(|k| self.files.of(&k).map(|v| (k, v))).collect()
        };
        let mut probes = self.probes.lock().unwrap();
        for (k, v) in found {
            probes.entry(k).or_insert(v);
        }
    }

    /// A media key's length and codecs, from ffprobe (once per key). A playlist's file is only opened when `ask` may
    /// have the login (gate.rs): None while it is in use, unless it was read before.
    fn probe(&self, core: &Core, ix: &Index, key: &str, ask: Ask, by: Player) -> Option<Value> {
        let known = || {
            let mut v = self.file_known(key)?;
            self.overlay_skips(core, key, &mut v);
            Some(v)
        };
        if let Some(v) = known() {
            return Some(v);
        }
        let Ask::Look(wait) = ask else { return self.read_probe(core, ix, key, ask, by) };
        // Opening an add-on's link can make a paid service fetch the file, and a torrent's asks others for it: not for a look.
        if addons::opens_for_play_only(key) {
            return None;
        }
        self.probe_loads.get(key.into(), || {
            if let Some(v) = known() {
                return Some(v);
            }
            let started = Instant::now();
            // The home server reads for every device; a phone couldn't itself.
            if let Some(v) = core.link.in_app().then(|| crate::logins::details(key)).flatten() {
                self.file_learned(key, v);
                return known();
            }
            let found = self.probe_here(core, ix, key, wait.saturating_sub(started.elapsed()));
            // Someone wanted to know: it's read when nobody is about (`idle_files`).
            if found.is_none() && login_of(core, key).is_some() {
                let mut wanted = self.wanted_files.lock().unwrap();
                if wanted.len() < 300 && !wanted.iter().any(|k| k == key) { wanted.push(key.to_string()); }
            }
            found
        })
    }

    /// Reads it on this device, for whoever asks. Apart from what waits for another device's answer: two devices that
    /// ask each other must not wait for each other.
    fn probe_here(&self, core: &Core, ix: &Index, key: &str, wait: Duration) -> Option<Value> {
        self.probe_loads.get(format!("here|{key}").into(), || {
            if let Some(mut v) = self.file_known(key) {
                self.overlay_skips(core, key, &mut v);
                return Some(v);
            }
            self.read_probe(core, ix, key, Ask::Look(wait), Player::Near(None))
        })
    }

    /// A file's details for a linked device (home.rs).
    pub(crate) fn details_here(&self, core: &Core, key: &str) -> Option<Value> {
        if addons::opens_for_play_only(key) {
            return self.probes.lock().unwrap().get(key).cloned();
        }
        self.probe_here(core, &*self.index()?, key, Duration::from_secs(15))
    }

    fn read_probe(&self, core: &Core, ix: &Index, key: &str, ask: Ask, by: Player) -> Option<Value> {
        // The player's play probe goes through the active debrid service first, as playing the torrent does.
        let torrent = key.starts_with("tor|") && matches!(ask, Ask::Play);
        let (input, agent) = if torrent {
            self.play_torrent(core, key, "127.0.0.1", &self.debrid).map(|u| (u, None))?
        } else {
            self.source(core, ix, key)?
        };
        let read = self.probe_file(core, key, &input, agent.as_deref(), ask, by);
        // A link the prober couldn't read is dead or expired: the next play must ask the service again.
        if read.is_none() && torrent {
            self.forget_torrent_link(key);
        }
        read
    }

    fn probe_file(&self, core: &Core, key: &str, input: &str, agent: Option<&str>, ask: Ask, by: Player) -> Option<Value> {
        let (_, ffprobe) = crate::skips::tools()?;
        let mut c = std::process::Command::new(ffprobe);
        c.args(["-v", "error", "-show_entries", "format=duration,size,bit_rate:stream=codec_type,codec_name,profile,width,height,color_transfer,channels,channel_layout:stream_tags=language:chapter=start_time,end_time:chapter_tags=title", "-of", "json"]);
        if let Some(a) = agent {
            c.args(["-user_agent", a]);
        }
        c.arg(input);
        no_window(&mut c);
        let run = |stop: &gate::Stop, c: &mut std::process::Command| stop.output(c, Duration::from_secs(30));
        let login = login_of(core, key);
        let printed = match (login.as_deref(), ask) {
            (None, _) => run(&gate::Stop::default(), &mut c)?,
            (Some(login), Ask::Play) => {
                let playing = GATE.stream(Some(login), key, by, core.provider.streams_allowed(login), false)?;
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
        self.file_learned(key, probe.clone());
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
    /// to the provider: it is closed again when this returns, and the login must be the caller's (gate.rs). `Some`
    /// with how long a media connection was really open when the provider answered with the file itself.
    fn redirect_look(&self, input: &str, agent: Option<&str>) -> (String, Option<Duration>) {
        if let Some(to) = self.known_redirect(input) {
            return (to, None);
        }
        let host = input.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
        if self.straight.lock().unwrap().contains(&host) {
            return (input.to_string(), None);
        }
        let mut b = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(8));
        if let Some(a) = agent {
            b = b.user_agent(a);
        }
        let agent = b.build();
        let started = Instant::now();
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
        let held = started.elapsed();
        if sent {
            // That was a stream to this provider. Once per provider, it gets a moment to notice the end of it.
            self.straight.lock().unwrap().insert(host);
            std::thread::sleep(Duration::from_millis(400));
        }
        let opened = sent.then_some(held);
        let Some(to) = to else {
            return (input.to_string(), opened);
        };
        self.redirects
            .lock()
            .unwrap()
            .insert(input.to_string(), (Instant::now(), to.clone()));
        (to, opened)
    }

    /// [`Self::redirect_look`] as the client API asks it: a media connection it opened is told to `logins` on
    /// `login`, so the provider counting it for minutes is not forgotten.
    fn redirected(&self, input: &str, agent: Option<&str>) -> String {
        self.redirect_look(input, agent).0
    }

    fn redirected_counted(&self, core: &Core, input: &str, agent: Option<&str>, login: Option<&str>) -> String {
        let allowed = login.map_or(usize::MAX, |l| core.provider.streams_allowed(l));
        self.resolved_url(input, agent, login, true, allowed, |login, held| crate::logins::read_closed(core, login, held))
    }

    /// Where to send a player or ffmpeg: the known redirect, or a fresh look only when the login allows another
    /// stream. On a one-stream login the look itself would be the provider's stream, so the address is passed on as
    /// it is and the player follows its redirect. `opened` is told of any media connection the look really opened.
    fn resolved_url(&self, input: &str, agent: Option<&str>, login: Option<&str>, free: bool, allowed: usize, opened: impl FnOnce(&str, Duration)) -> String {
        if !input.starts_with("http") {
            return input.to_string();
        }
        if free && allowed > 1 {
            let (to, was_open) = self.redirect_look(input, agent);
            if let (Some(login), Some(held)) = (login, was_open) {
                opened(login, held);
            }
            to
        } else {
            self.known_redirect(input).unwrap_or_else(|| input.to_string())
        }
    }

    /// Sends a player straight to a media key's file (a redirect to where the provider keeps it, or this PC's
    /// /media URL), so a player that reads MKV and seeks by byte range (Media Foundation, mpv) plays it as it is.
    /// `prefix`: what core's own addresses start with for this asker (`crate::located`).
    /// `ask`: when another of our devices is on the playlist's last stream, 409 and who it is, instead (logins.rs).
    pub fn direct(&self, core: &Core, request: tiny_http::Request, key: &str, resolve_only: bool, prefix: &str, ask: bool) {
        let by = player(&request);
        let login = login_of(core, key);
        let allowed = login.as_deref().map_or(usize::MAX, |l| core.provider.streams_allowed(l));
        if let Some(holder) = ask.then(|| login.as_ref().and_then(|_| crate::logins::holder_for(core, key, Some(&by)))).flatten() {
            let body = json!({ "error": "in use", "holder": holder }).to_string();
            let json = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..]).unwrap();
            let _ = request.respond(tiny_http::Response::from_string(body).with_status_code(409).with_header(json));
            return;
        }
        // Same hard admission as a core stream: another player, viewer or stream on a full login is refused, not cut
        // off, until a person has completed an explicit takeover (`logins::stop`).
        let Some(free) = login.as_deref().map_or(Some(true), |login| GATE.play_checked(login, key, by.clone(), allowed, beside_request(&request))) else {
            let holder = login.as_ref().and_then(|_| crate::logins::holder_for(core, key, Some(&by)));
            let body = json!({ "error": "in use", "holder": holder }).to_string();
            let json = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..]).unwrap();
            let _ = request.respond(tiny_http::Response::from_string(body).with_status_code(409).with_header(json));
            return;
        };
        // Resolution may still fail (a dead key, an offline channel): the play row goes with the 404, and playback is
        // only noted once there is something to play.
        let mut opening = Opening { login: login.as_deref(), key, committed: false };
        if let Some(id) = key.strip_prefix("own:") {
            if self.servers.contains(core, id) {
                if resolve_only {
                    match self.servers.base(core, id) {
                        Some(base) => {
                            crate::skips::note_playback();
                            opening.done();
                            let _ = request.respond(play_from_here(&base));
                        }
                        None => { let _ = request.respond(tiny_http::Response::empty(404)); }
                    }
                } else {
                    crate::skips::note_playback();
                    opening.done();
                    self.servers.serve(core, request, id);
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
                    crate::skips::note_playback();
                    opening.done();
                    let _ = request.respond(play_from_here(&base));
                } else {
                    crate::skips::note_playback();
                    opening.done();
                    self.remote_media.serve(core, request, id);
                }
                return;
            }
        }
        // The home server has the provider's connection for all of them, when that is on.
        if let Some(to) = crate::pass::way(core, key).and_then(|to| location(&crate::located(prefix, &to))) {
            if let (Some(login), false) = (login.as_deref(), resolve_only) {
                crate::logins::bound_opening(core, login, key);
            }
            crate::skips::note_playback();
            opening.done();
            let _ = request.respond(tiny_http::Response::empty(302).with_header(to));
            return;
        }
        let mut added = None;
        if key.starts_with("add|") {
            added = self.addon_link(core, key);
            if let Some((url, headers)) = added.as_ref().filter(|(_, h)| !h.is_empty()) {
                if resolve_only {
                    // "Play it from this address": core asks with the headers it wants.
                    crate::skips::note_playback();
                    opening.done();
                    let _ = request.respond(tiny_http::Response::empty(204));
                } else {
                    crate::skips::note_playback();
                    opening.done();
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
        // Why a live stream can't be played, for the player to say: "clip" or "nothing" is what's on it, "gone" when core has
        // no address for it. A provider that is busy says so itself, to the player.
        let mut why = "";
        let to = if key.starts_with("add|") {
            added.map(|(url, _)| url).or_else(|| self.torrent_instead(core, key, &host))
        } else if key.starts_with("live|") {
            // Its list of parts says at once when there's nothing on it. That is what the player asks for first anyway, so it
            // takes no second connection; a stream that has none isn't looked at here.
            let url = live::direct(core, key);
            why = url.as_ref().map_or(Some("gone"), |url| live_look::empty(core, &key["live|".len()..], url)).unwrap_or("");
            url.filter(|_| why.is_empty())
        } else if key.starts_with("past|") {
            live_pages::past(core, key).map(|p| p.0)
        } else if key.starts_with("tor|") {
            self.play_torrent(core, key, &host, &self.debrid)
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
                    self.resolved_url(&input, agent.as_deref(), login.as_deref(), free, allowed, |login, held| {
                        crate::logins::read_closed(core, login, held)
                    })
                })
        };
        let to = to.and_then(|to| location(&crate::located(prefix, &to)));
        if let Some(login) = login.as_deref() {
            if !resolve_only && to.is_some() && matches!(key.split('|').next(), Some("movie" | "ep" | "live" | "past")) {
                crate::logins::bound_opening(core, login, key);
            }
        }
        let reply = match to {
            Some(to) => {
                crate::skips::note_playback();
                opening.done();
                tiny_http::Response::from_string("")
                    .with_status_code(302)
                    .with_header(to)
                    .with_header(
                        tiny_http::Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap(),
                    )
            }
            None => {
                let reply = tiny_http::Response::from_string("can't open that").with_status_code(404);
                match tiny_http::Header::from_bytes(&b"X-Why"[..], why.as_bytes()) {
                    Ok(said) if !why.is_empty() => reply.with_header(said),
                    _ => reply,
                }
            }
        };
        let _ = request.respond(reply);
    }

    /// Plays a media key as fragmented MP4 from `start` seconds: the video as it is, the sound as stereo AAC, so a
    /// browser or Media Foundation can play what the provider sends as MKV, TS, AC3 or DTS. ffmpeg runs for as long
    /// as the client reads; the answer goes from its own thread, so long plays don't hold the server's workers.
    /// A new play or a seek ends the same player's one before it (gate.rs).
    pub fn stream(&self, core: &Core, request: tiny_http::Request, key: &str, start: f64) {
        let by = player(&request);
        let login = login_of(core, key);
        let allowed = login.as_deref().map_or(usize::MAX, |l| core.provider.streams_allowed(l));
        // Admission before any provider connection: an occupied login is refused, not opened alongside the other.
        let Some(playing) = GATE.stream(login.as_deref(), key, by.clone(), allowed, beside_request(&request)) else {
            if let Some(holder) = login.as_ref().and_then(|_| crate::logins::holder_for(core, key, Some(&by))) {
                let body = json!({ "error": "in use", "holder": holder }).to_string();
                let json = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..]).unwrap();
                let _ = request.respond(tiny_http::Response::from_string(body).with_status_code(409).with_header(json));
            } else {
                let _ = request.respond(tiny_http::Response::from_string("too many streams").with_status_code(503));
            }
            return;
        };
        let source = if key.starts_with("tor|") {
            self.play_torrent(core, key, "127.0.0.1", &self.debrid).map(|u| (u, None))
        } else {
            self.index().and_then(|ix| self.source(core, &ix, key))
        };
        let (Some((input, agent)), Some((ffmpeg, _))) = (source, crate::skips::tools()) else {
            let _ = request
                .respond(tiny_http::Response::from_string("can't open that").with_status_code(404));
            return;
        };
        crate::skips::note_playback();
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
        let input = self.resolved_url(&input, agent.as_deref(), login.as_deref(), playing.look, allowed, |login, held| {
            crate::logins::read_closed(core, login, held)
        });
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
        if let Some(login) = login.as_deref() {
            crate::logins::bound_opening(core, login, key);
        }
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
        // Cold path only (≤6h cache): the three lists and their pages are fetched all at once. A list is in its pages' order
        // and ends before the first that failed.
        let started = Instant::now();
        let got: Vec<(&'static str, Vec<i64>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = lists
                .iter()
                .map(|(name, path)| {
                    scope.spawn(move || {
                        let pages: Vec<Option<Value>> = std::thread::scope(|scope| {
                            let asked: Vec<_> = (1..=3).map(|page| scope.spawn(move || tmdb(core, path, &format!("page={page}")))).collect();
                            asked.into_iter().map(|h| h.join().ok().flatten()).collect()
                        });
                        let mut ids = Vec::new();
                        for v in pages.into_iter().map_while(|page| page) {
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
        let listed = if ix.count(shows) == 0 && self.addons.has(core) {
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
            let (info, q) = ix.listed(shows, id)?;
            let mut c = info_card(&info, shows, q);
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
        let mut shelves = crate::discovery::Shelves::default();
        shelves.add("trending", "Trending this week", "posters", 1, pick("trending", 14, false));
        shelves.add("new", if shows { "Airing now" } else { "New releases" }, "wide", 1, pick("new", 8, true));
        shelves.add("popular", "Popular", "posters", 1, pick("popular", 14, false));
        if shelves.is_empty() {
            // Nobody says what's popular: what the playlists themselves have to show.
            let year = i64::from(jasktv_engine::live::events::date(crate::link::now_ms() / 86_400_000).0);
            for (id, title, ids) in own_shelves(ix, shows, year) {
                let items: Vec<Value> = ids.iter().filter_map(|id| card(*id)).collect();
                featured.extend(items.iter().filter(|c| c["backdrop"].is_string() && c["overview"].is_string()).take(3).cloned());
                shelves.add(id, &title, "posters", 4, items);
            }
            featured.truncate(6);
        }
        // A playlist that says nothing of its films still has a banner over them.
        if featured.is_empty() && !shelves.is_empty() && !shows && core.link.synced(crate::free::on) {
            featured = crate::discovery::featured();
        }
        let (mut shelves, waiting) = self.with_personal(core, ix, shows, &featured, shelves.done(), &card);
        if !owned.is_empty() {
            let recent: Vec<Value> = owned.iter().take(20).map(|o| o.card.clone()).collect();
            shelves.insert(shelves.len().min(1), json!({ "id": "server-recent", "title": "Recently added to your server", "style": "posters", "items": recent }));
        }
        // Enabled add-on catalogs below the rest; with none installed this reads nothing and asks nothing.
        shelves.extend(self.addons.rows(core, &self.titles, shows));
        // MDBList lists switched on: no key means no request and no rows.
        shelves.extend(mdblist::shelves(core, shows));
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
        let all: Vec<Value> = if include_all {
            let from_lists = lists.iter().flat_map(|(_, ids)| ids.iter().copied()).filter(|id| listed.contains_key(id));
            let mut seen = HashSet::new();
            ix.first(shows, 400).into_iter().chain(from_lists).filter(|id| seen.insert(*id)).filter_map(card).collect()
        } else {
            Vec::new()
        };
        // Move the finished cards into the response without serializing each Value again.
        let mut home = json!({ "allTitle": if shows { "All shows" } else { "All movies" } });
        // Whose rows are among them, for a device that borrows the page.
        home["profile"] = json!(core.link.profile());
        // There will be more in a moment: the app asks again.
        if waiting { home["cached"] = json!(true); }
        home["featured"] = Value::Array(featured);
        home["shelves"] = Value::Array(shelves);
        home["catalogueReady"] = json!(ix.count(shows) > 0 || !listed.is_empty());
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
        let text = |k: &str| query.get(k).map_or("", String::as_str);
        let number = |k: &str| query.get(k).and_then(|v| v.parse::<usize>().ok());
        let q = text("q").trim().to_lowercase();
        let (items, total) = catalogue_page(ix, &owned_snapshot(core), &Wanted {
            shows,
            playlist: query.get("playlist").map(String::as_str),
            scope: text("scope"),
            q: &q,
            genre: text("genre"),
            sort: query.get("sort").map_or("title", |s| if matches!(s.as_str(), "recent" | "year" | "rating") { s } else { "title" }),
            offset: number("offset").unwrap_or(0),
            limit: number("limit").unwrap_or(200).clamp(1, 100_000),
        });
        json!({ "items": items, "total": total })
    }

    // ---- a title ------------------------------------------------------------------------------------------------

    fn recent_show(
        ix: &Index,
        id: i64,
        positions: &serde_json::Map<String, Value>,
    ) -> Option<ShowCopy> {
        ix.shows(id).into_iter().max_by_key(|c| {
            let prefix = format!("ep|{}|{}/", ix.logins[c.login].uid, c.series);
            let at = positions
                .iter()
                .filter(|(k, p)| k.starts_with(&prefix) && meaningful(p))
                .filter_map(|(_, p)| p["t"].as_i64())
                .max()
                .unwrap_or(0);
            (at, c.quality, c.added)
        })
    }

    fn preferred_show(ix: &Index, id: i64, policy: SourcePolicy) -> Option<ShowCopy> {
        ix.shows(id).into_iter().min_by_key(|c| {
            let name = ix.show_of(c.login, &c.series).map_or(String::new(), |s| s.1);
            (policy.rank(&name, c.quality as i64, None), -c.added)
        })
    }

    /// A title's page. Unless it may `wait`, it is what is known here, and "coming" says what else there will be: TMDB's
    /// "details", and "files", when what can be played isn't all known.
    fn title(&self, core: &Core, ix: &Index, show: bool, id: i64, policy: SourcePolicy, wait: bool) -> Value {
        self.recall(ix, show, id);
        let policy = policy.of(ix, show, id);
        let positions = self.positions(core);
        let mut coming: Vec<&str> = Vec::new();
        // The versions of a show whose episodes are read: the one to play, and the one watched last.
        let pref = pref_value(core, show, id, None);
        let recent = if show { Self::recent_show(ix, id, &positions) } else { None };
        let preferred = if show { Self::chosen_show(ix, id, pref.as_deref(), policy) } else { None };
        // Keep the exact version for a resume, but offer suitable versions of unwatched episodes.
        let resumed = recent.as_ref().filter(|c| preferred.as_ref().is_none_or(|p| p.login != c.login || p.series != c.series)).filter(|c| {
            let prefix = format!("ep|{}|{}/", ix.logins[c.login].uid, c.series);
            positions.iter().any(|(k, p)| k.starts_with(&prefix) && meaningful(p))
        });
        let read: Vec<&ShowCopy> = preferred.iter().chain(resumed).collect();
        let unread: Vec<&ShowCopy> = read.iter().copied().filter(|c| !self.series_here(ix, c.login, &c.series)).collect();
        // TMDB and the playlists have nothing to do with each other: whoever isn't known yet is asked at the same time.
        let local = id >= ext_titles::LOCAL_BASE;
        if wait && local {
            self.addons.load_title(core, &self.titles, show, id);
        }
        let d = if wait {
            std::thread::scope(|scope| {
                for c in &unread {
                    scope.spawn(|| self.series_info(core, ix, c.login, &c.series, true));
                }
                details(core, show, id)
            })
        } else {
            if !unread.is_empty() { coming.push("files"); }
            if details_here(core, show, id) { details(core, show, id) } else { coming.push("details"); None }
        };
        let info = ix.info(show, id);
        let runtime_seconds = d.as_ref().and_then(|d| d["runtime"].as_f64().filter(|m| *m > 0.0)).map(|m| m * 60.0);
        let mut card = title_card(info.as_ref(), d.as_ref(), show, id);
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
        let with_addons = self.addons.may_have(core, show, id);
        let mut out = json!({ "card": card, "details": d, "own": own_files, "addons": with_addons, "torrents": core.search.can_search() && core.search.can_play() });
        if !show {
            let mut copies: Vec<Value> = {
                let mut cs = ix.films(id);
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
            };
            // Neither an add-on nor a search for torrents is asked for a page, so this row stands for what they would play:
            // when that is what was set or watched last, or there is nothing else.
            let set = pref_value(core, false, id, None).and_then(|p| addons::Key::parse(&p));
            let row = addons::film_copy(id, &positions, set.as_ref(), policy);
            if if row["origin"] == "torrent" { core.search.can_play() } else { with_addons } {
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
                // It goes on from there, in the copy that was set when one was.
                let set = pref_value(core, false, id, None);
                let file = set.and_then(|p| own_files.iter().chain(copies.iter()).find(|c| pref_matches(&p, c["mediaKey"].as_str().unwrap_or("")))).unwrap_or(f);
                let play = json!({"url": file["url"], "title": out["card"]["title"], "mediaKey": file["mediaKey"],
                    "intro": file["intro"], "credits": file["credits"]});
                let mut row = json!({"key": file["mediaKey"], "card": out["card"], "name": out["card"]["title"], "play": play});
                set_progress(&mut row, &f["position"]);
                out["continuation"] = row;
            }
            if out["continuation"].is_null() {
                let pref = pref_value(core, false, id, None);
                // A known slow away line picks the first home copy that fits over the usual best copy.
                let away_key = measured_home(core).and_then(|(bps, ids)| {
                    let mut home: Vec<&Value> = own_files.iter().filter(|f| f["id"].as_str().is_some_and(|id| ids.contains(id))).collect();
                    home.sort_by_key(|f| {
                        (
                            !pref
                                .as_deref()
                                .is_some_and(|p| pref_matches(p, f["mediaKey"].as_str().unwrap_or(""))),
                            policy.rank_row(f),
                        )
                    });
                    let seconds = away_seconds(own_files.iter().chain(copies.iter()), runtime_seconds);
                    let n = crate::away::choice(home.iter().copied(), Some(bps), seconds)?;
                    home.get(n).and_then(|f| f["mediaKey"].as_str()).map(str::to_string)
                });
                let best = away_key
                    .as_deref()
                    .and_then(|key| own_files.iter().chain(copies.iter()).find(|f| f["mediaKey"].as_str() == Some(key)))
                    .or_else(|| {
                        own_files.iter().chain(copies.iter()).min_by_key(|f| {
                            (
                                !pref
                                    .as_deref()
                                    .is_some_and(|p| pref_matches(p, f["mediaKey"].as_str().unwrap_or(""))),
                                policy.rank_row(f),
                            )
                        })
                    });
                if let Some(f) = best {
                    out["recommended"] = json!({"key": f["mediaKey"], "play": {"url": f["url"], "title": out["card"]["title"],
                        "mediaKey": f["mediaKey"], "intro": f["intro"], "credits": f["credits"]}});
                }
            }
            out["copies"] = json!(copies);
        } else {
            let mut episodes: Vec<Value> = read.iter().flat_map(|c| {
                // One that couldn't be had just now isn't asked for twice.
                if self.series_here(ix, c.login, &c.series) { self.provider_episodes(core, ix, c.login, &c.series, &positions) }
                else { self.provider_episodes_cached(ix, c.login, &c.series, &positions) }
            }).collect();
            for c in ix.shows(id).iter().filter(|c| {
                [&preferred, &recent].iter().all(|p| p.as_ref().is_none_or(|p| p.login != c.login || p.series != c.series))
            }) {
                episodes.extend(self.provider_episodes_cached(ix, c.login, &c.series, &positions));
            }
            let set = pref.as_deref().and_then(addons::Key::parse);
            let from_addons = with_addons || set.is_some() || !addons::positions_of(&positions, true, id).is_empty();
            if local {
                episodes = self.local_episodes(id, &positions, policy);
            } else if from_addons && !wait && !addons::episodes_here(core, id) {
                if !coming.contains(&"files") { coming.push("files"); }
            } else if from_addons {
                episodes = self.with_addon_episodes(core, id, &own_files, episodes, &positions, set, policy);
            }
            let probes = self.probes.lock().unwrap();
            for e in &mut episodes {
                if let Some(probe) = probes.get(e["mediaKey"].as_str().unwrap_or("")) {
                    e["probe"] = probe.clone();
                }
            }
            drop(probes);
            let mut combined: Vec<Value> = own_files.iter().chain(episodes.iter()).cloned().collect();
            mark_set(core, id, &mut combined);
            let mut merged = source_policy::ordered_episodes(combined, policy);
            if let Some((bps, ids)) = measured_home(core) {
                let seconds = away_seconds(own_files.iter().chain(episodes.iter()), runtime_seconds);
                for row in merged.iter_mut() {
                    // What a person set isn't changed for them.
                    if row["set"] == true { continue; }
                    let (Some(season), Some(episode)) = (row["season"].as_i64(), row["episode"].as_i64()) else { continue };
                    let mut home: Vec<&Value> = own_files
                        .iter()
                        .filter(|f| f["id"].as_str().is_some_and(|id| ids.contains(id)))
                        .filter(|f| f["season"].as_i64() == Some(season) && f["episode"].as_i64() == Some(episode))
                        .collect();
                    home.sort_by_key(|f| policy.rank_row(f));
                    let Some(n) = crate::away::choice(home.iter().copied(), Some(bps), seconds) else { continue };
                    let mut fit = (*home[n]).clone();
                    // The merge chose the position across copies. Only the file changes.
                    fit["position"] = row["position"].take();
                    *row = fit;
                }
            }
            out["continuation"] = continuation(&out["card"], &merged).unwrap_or(Value::Null);
            if out["continuation"].is_null() && !merged.is_empty() {
                out["recommended"] = episode_choice(&out["card"], &merged, 0, false);
            }
            out["episodes"] = json!(episodes);
            // Which copy of each episode Play takes, for the app's own list of them: decided here, once.
            let chosen: HashSet<&str> = merged.iter().filter_map(|r| r["mediaKey"].as_str()).collect();
            for list in ["own", "episodes"] {
                for row in out[list].as_array_mut().into_iter().flatten() {
                    if row["mediaKey"].as_str().is_some_and(|k| chosen.contains(k)) { row["chosen"] = json!(true); }
                }
            }
        }
        if !wait { out["coming"] = json!(coming); }
        out
    }

    /// The version of a show its episodes are taken from: the one that was set, else the most suitable.
    fn chosen_show(ix: &Index, id: i64, pref: Option<&str>, policy: SourcePolicy) -> Option<ShowCopy> {
        pref.and_then(pref_series)
            .and_then(|(uid, series)| ix.shows(id).into_iter().find(|c| ix.logins[c.login].uid == uid && c.series == series))
            .or_else(|| Self::preferred_show(ix, id, policy))
    }

    fn series_file(&self, l: &Login, series: &str) -> PathBuf {
        self.dir.join("series").join(format!("{}-{}.json", &crate::provider::source_key("XTREAM", &l.url, &l.user)[..16], series.replace(['/', '\\'], "")))
    }

    /// Whether [`Self::series_info`] has a show's episodes here, and won't wait for its playlist.
    fn series_here(&self, ix: &Index, login: usize, series: &str) -> bool {
        let Some(l) = ix.logins.get(login) else { return true };
        let held = self.series.lock().unwrap().get(&format!("{}|{series}", l.uid)).is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(6 * 3600));
        held || self.series_file(l, series).exists()
    }

    fn series_info(
        &self,
        core: &Core,
        ix: &Index,
        login: usize,
        series: &str,
        fresh: bool,
    ) -> Option<Arc<Vec<series::Episode>>> {
        let _ = core;
        let l = ix.logins.get(login)?;
        let key = format!("{}|{series}", l.uid);
        let held = self.series.lock().unwrap().get(&key).cloned();
        if let Some((at, v)) = &held {
            if !fresh || at.elapsed() < Duration::from_secs(6 * 3600) {
                return Some(v.clone());
            }
        }
        let file = self.series_file(l, series);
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
            let v = Arc::new(series::read(&v));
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
            let v = Arc::new(series::read(&v));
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
        let Some(episodes) = self.series_info(core, ix, login, series, true) else {
            return vec![];
        };
        Self::episodes_as_shown(ix, login, series, positions, &episodes)
    }

    fn episodes_as_shown(
        ix: &Index,
        login: usize,
        series: &str,
        positions: &serde_json::Map<String, Value>,
        episodes: &[series::Episode],
    ) -> Vec<Value> {
        let l = &ix.logins[login];
        let source_name = ix.show_of(login, series).map_or(String::new(), |s| s.1);
        let source_name = source_name.as_str();
        let mut out: Vec<Value> = episodes.iter().map(|e| {
            let key = format!("ep|{}|{series}/{}", l.uid, e.id);
            json!({ "season": e.season, "episode": e.n, "name": e.name, "overview": e.plot, "still": e.still, "mediaKey": key,
                "url": format!("{}/series/{}/{}/{}.{}", l.url, l.user, l.pass, e.id, e.ext), "position": positions.get(&key),
                "quality": quality(source_name), "sourceName": source_name, "probe": e.probe(), "added": e.added,
                "label": format!("S{} E{}", e.season, e.n) })
        }).collect();
        out.sort_by_key(|e| {
            (
                e["season"].as_i64().unwrap_or(0),
                e["episode"].as_i64().unwrap_or(0),
            )
        });
        out
    }

    // ---- positions and Keep watching ---------------------------------------------------------------------------

    /// Every saved position of the profile this device is on: own files ("own:<id>") and the account's ("movie|…", "ep|…").
    fn positions(&self, core: &Core) -> serde_json::Map<String, Value> {
        let profile = core.link.profile();
        let main = profile == "main";
        // What this device kept before the account did, and Jellyfin's own, are the first profile's.
        let mut out = if main { self.own.lock().unwrap().clone() } else { Default::default() };
        core.link.synced(|s| {
            for (k, v) in &s.positions {
                let Some(rest) = k.strip_prefix(&profile).and_then(|r| r.strip_prefix('|')) else { continue };
                // positions.json is from when these stayed on the device that played them.
                let at = |p: &Value| p["t"].as_i64().unwrap_or(0);
                if out.get(rest).is_none_or(|kept| at(kept) <= at(v)) {
                    out.insert(rest.to_string(), v.clone());
                }
            }
        });
        for (key, value) in if main { self.servers.positions(core) } else { Default::default() } {
            if out.get(&key).and_then(|p| p["t"].as_i64()).unwrap_or(0)
                < value["t"].as_i64().unwrap_or(0)
            {
                out.insert(key, value);
            }
        }
        // A file of your own, an add-on's stream or a torrent was chosen by hand: a short look counts there too.
        for (_, value) in out.iter_mut().filter(|(k, _)| k.starts_with("own:") || addons::opens_for_play_only(k)) {
            value["own"] = json!(true);
        }
        out
    }

    /// Where the file of `key` is, for this device to hand on to a TV: the login's stream is this device's from now on.
    pub(crate) fn for_tv(&self, core: &Core, key: &str, released: Option<u64>) -> Option<(String, Option<String>, Option<gate::TvPlay>)> {
        let ix = self.index()?;
        // Resolve first: an unknown key hands nothing to the TV, so it must leave no play row behind.
        let (url, agent) = if key.starts_with("tor|") {
            (self.play_torrent(core, key, "127.0.0.1", &self.debrid)?, None)
        } else {
            self.source(core, &ix, key)?
        };
        let login = login_of(core, key);
        let allowed = login.as_deref().map_or(usize::MAX, |l| core.provider.streams_allowed(l));
        let slot = match login.as_deref() {
            Some(login) => Some(GATE.tv(login, key, allowed, released)?),
            None if released.is_some() => return None,
            None => None,
        };
        let url = self.resolved_url(&url, agent.as_deref(), login.as_deref(), false, allowed, |login, held| {
            crate::logins::read_closed(core, login, held)
        });
        if let Some(login) = login.as_deref() {
            crate::logins::bound_opening(core, login, key);
        }
        crate::skips::note_playback();
        Some((url, agent, slot))
    }

    /// Keeps how far a film on a TV is, as the player here would.
    pub(crate) fn keep_position(&self, core: &Core, v: &Value) {
        if let Some(Err(e)) = self.index().map(|ix| self.save_position(core, &ix, v)) {
            eprintln!("tv: position not kept: {e}");
        }
    }

    fn save_position(&self, core: &Core, ix: &Index, v: &Value) -> Result<(), String> {
        let key = v["key"].as_str().ok_or("no key")?;
        let profile = core.link.profile();
        let (p, d) = (v["p"].as_i64().ok_or("no p")?, v["d"].as_i64().unwrap_or(0));
        let record = json!({ "p": p, "d": d, "t": now_ms() });
        if v["final"] != true {
            crate::skips::note_playback();
        }
        if let Some(login) = login_of(core, key) {
            GATE.heard(&login, key, v["final"] == true);
        }
        if let Some(id) = key.strip_prefix("own:") {
            if server_prefix(id) {
                if !self.servers.contains(core, id) {
                    return Err("unknown server item".into());
                }
                if profile == "main" {
                    self.servers.report(core, id, p, v["final"] == true);
                }
                let full = format!("{profile}|{key}");
                core.link.remember_position(&full, record.clone());
                if v["final"] == true { self.trigger_history("playback-finish"); }
                let urgent = v["final"].as_bool().unwrap_or(false);
                let link = core.link.clone();
                let lan = core.lan.clone();
                std::thread::spawn(move || {
                    let _ = link.sync_position(&full, record, urgent, |r| lan.share(r));
                });
                return Ok(());
            }
        }
        let mut parts = key.splitn(3, '|');
        let (kind, uid) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let provider = matches!(kind, "movie" | "ep") && ix.logins.iter().any(|l| l.uid == uid);
        // Your own server's files too: every device sees the same library, so it should see how far you are.
        if !provider && !key.starts_with("own:") && addons::Key::parse(key).is_none() {
            return Err("unknown key".into());
        }
        let full = format!("{profile}|{key}");
        core.link.remember_position(&full, record.clone());
        if v["final"] == true { self.trigger_history("playback-finish"); }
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

    /// The titles on this profile's watchlist.
    fn watchlisted(&self, core: &Core, ix: &Index) -> Vec<(bool, i64)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let profile = core.link.profile();
        core.link.synced(|synced| {
            for ((collection, key), _) in &synced.shared {
                if collection != "fv" {
                    continue;
                }
                let Some(key) = profiles::listed(key, &profile) else { continue };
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
                                ix.show_of(login, id).and_then(|v| v.0)
                            } else {
                                ix.film_of(login, id)
                            }
                        })
                };
                if let Some(id) = tmdb.filter(|id| seen.insert((show, *id))) {
                    out.push((show, id));
                }
            }
        });
        // Imported titles saved in the profile's "xp" rows are on the watchlist too.
        for show in [false, true] {
            for row in self.titles.imported(core, show) {
                if row["saved"] != true { continue; }
                if let Some(id) = row["tmdb"].as_i64().filter(|id| seen.insert((show, *id))) {
                    out.push((show, id));
                }
            }
        }
        out
    }

    /// Their cards, with where they were left off: what was watched last first.
    fn watchlist(&self, core: &Core, ix: &Index, activity: &[Value]) -> Vec<Value> {
        let mine = owned_snapshot(core);
        let mut own: HashMap<(bool, i64), &Owned> = HashMap::new();
        for o in mine.iter() {
            if let Some(id) = o.tmdb { own.entry((o.show, id)).or_insert(o); }
        }
        let mut cards = Vec::new();
        // In no playlist and not on this computer: an add-on has it, or it's something to get.
        let mut elsewhere: Vec<(bool, i64)> = Vec::new();
        for (show, id) in self.watchlisted(core, ix) {
            if let Some(info) = ix.info(show, id) {
                // Best copy quality and the owned mark, as the home shelves carry them: the
                // watchlist poster's badges draw from the same fields everywhere else.
                let mut c = info_card(&info, show, ix.best(show, id));
                c["owned"] = json!(own.contains_key(&(show, id)));
                // Whether there is one to play at all: the app finds these by name itself (its held.rs), as search does.
                c["playlists"] = json!(ix.listed(show, id).is_some());
                cards.push(c);
            } else if let Some(o) = own.get(&(show, id)) {
                cards.push(o.card.clone());
            } else {
                elsewhere.push((show, id));
            }
        }
        // TMDB says what those are, a few at a time; its answers are kept.
        for some in elsewhere.chunks(6) {
            cards.extend(std::thread::scope(|s| {
                let asked: Vec<_> = some.iter().map(|&(show, id)| s.spawn(move || details(core, show, id).map(|d| title_card(None, Some(&d), show, id)))).collect();
                asked.into_iter().filter_map(|a| a.join().ok().flatten()).collect::<Vec<_>>()
            }));
        }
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
        let profile = core.link.profile();
        let mut keys = vec![canonical];
        if profile != "main" {
            keys[0] = format!("p:{profile}|{}", keys[0]);
        } else if show {
            keys.extend(ix.shows(id).iter().map(|c| format!("{kind}|{}|{}", ix.logins[c.login].uid, c.series)));
        } else {
            keys.extend(ix.films(id).iter().map(|c| format!("{kind}|{}|{}", ix.logins[c.login].uid, c.stream)));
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
            if id >= ext_titles::LOCAL_BASE {
                self.clear_imported_saved(core, show, id)?;
            }
        }
        Ok(())
    }

    /// Takes an imported title off the watchlist: its "xp" rows lose their saved mark for this profile.
    fn clear_imported_saved(&self, core: &Core, show: bool, id: i64) -> Result<(), String> {
        let Some((item, _)) = self.titles.stream_ref(show, id) else { return Ok(()) };
        let profile = core.link.profile();
        let prefix = format!("p:{profile}|ext|{}|{item}|", if show { "series" } else { "movie" });
        let rows: Vec<(String, Value)> = core.link.synced(|s| {
            s.shared.iter().filter(|((c, k), v)| c == "xp" && k.as_str().starts_with(prefix.as_str()) && v["saved"] == true).map(|((_, k), v)| {
                let mut next = v.clone();
                next["saved"] = json!(false);
                (k.clone(), next)
            }).collect::<Vec<(String, Value)>>()
        });
        if rows.is_empty() { return Ok(()); }
        core.link.put_many("xp", rows, |r| core.lan.share(r))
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
        let profile = core.link.profile();
        core.link.synced(|synced| activity.iter().filter(|row| still_watching(synced, &profile, row)).take(WATCHING_SHOWN).cloned().collect())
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
        let key = format!("{}|{identity}", core.link.profile());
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

    /// Which of the library's titles the profile of these positions has seen to the end, whatever copy of them it was. Worked
    /// out again only when something was finished, the library or the catalogue changed, or a show's episodes that weren't
    /// here came: the app asks for the library twice a minute.
    fn watched_of(&self, positions: &serde_json::Map<String, Value>, ix: &Arc<Index>, mine: &Arc<Vec<Owned>>) -> Arc<Vec<bool>> {
        let done: HashSet<&str> = positions.iter().filter(|(_, p)| finished(p)).map(|(k, _)| k.as_str()).collect();
        // The same whatever order they come in: a map's keys are in one order.
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for (k, _) in positions.iter().filter(|(_, p)| finished(p)) { std::hash::Hash::hash(k, &mut h); }
        let of = std::hash::Hasher::finish(&h);
        let mut held = self.watched.lock().unwrap();
        if let Some(w) = held.as_ref().filter(|w| w.of == of && Arc::ptr_eq(&w.index, ix) && Arc::ptr_eq(&w.mine, mine)
            && !w.away.iter().any(|(login, of)| self.series_here(ix, *login, of))) {
            return w.titles.clone();
        }
        // A playlist's or an add-on's copies count for the title they are of.
        let (mut films, mut episodes) = (HashSet::new(), HashSet::new());
        let own_shows: HashSet<i64> = mine.iter().filter(|o| o.show).filter_map(|o| o.tmdb).collect();
        let (mut series, mut away) = (HashSet::new(), Vec::new());
        for key in &done {
            if let Some(k) = addons::Key::parse(key) {
                match k.at { Some((s, e)) => { episodes.insert((k.tmdb, s, e)); } None => { films.insert(k.tmdb); } }
                continue;
            }
            let mut parts = key.splitn(3, '|');
            let (Some(kind), Some(uid), Some(id)) = (parts.next(), parts.next(), parts.next()) else { continue };
            let Some(login) = ix.logins.iter().position(|l| l.uid == uid) else { continue };
            match (kind, id.split_once('/')) {
                ("movie", _) => films.extend(ix.film_of(login, id)),
                ("ep", Some((of, _))) if series.insert((login, of)) => {
                    let Some(tmdb) = ix.show_of(login, of).and_then(|s| s.0).filter(|t| own_shows.contains(t)) else { continue };
                    // Finished on another device: which episodes they were isn't known until this one has the show's list.
                    if !self.series_here(ix, login, of) { away.push((login, of.to_string())); continue; }
                    let all = self.provider_episodes_cached(ix, login, of, positions);
                    episodes.extend(all.iter().filter(|e| finished(&e["position"])).filter_map(|e| Some((tmdb, e["season"].as_i64()?, e["episode"].as_i64()?))));
                }
                _ => {}
            }
        }
        let titles = Arc::new(watched_titles(mine, &done, films, episodes));
        *held = Some(Watched { of, index: ix.clone(), mine: mine.clone(), away, titles: titles.clone() });
        titles
    }

    fn activity(&self, core: &Core, ix: &Index, policy: SourcePolicy) -> Vec<Value> {
        self.activity_of(core, ix, policy, None)
    }

    /// With `only`, no more than a page needs, which with years of watching is a small part: as many as Continue watching
    /// shows, and after those just these titles.
    fn activity_of(&self, core: &Core, ix: &Index, policy: SourcePolicy, only: Option<&[(bool, i64)]>) -> Vec<Value> {
        let only: Option<HashSet<String>> = only.map(|o| o.iter().map(|&(show, id)| title_identity(&json!({ "show": show, "tmdb": id }))).collect());
        let profile = core.link.profile();
        let mut shown = 0;
        let positions = self.positions(core);
        let mut rows: Vec<_> = positions.iter().filter(|(_, v)| meaningful(v)).collect();
        rows.sort_by_key(|(_, v)| -v["t"].as_i64().unwrap_or(0));
        let mine = owned_snapshot(core);
        let index = OwnedIndex::new(&mine);
        let mut out = Vec::new();
        let mut seen_titles = HashSet::new();
        let mut seen_series = HashSet::new();
        for (key, pos) in rows {
            let mut own = None;
            let candidate = if let Some(id) = key.strip_prefix("own:") {
                // Told before its files are copied: every episode seen of a show comes by here, and only the newest counts.
                let found = index.file(id);
                if found.is_some_and(|(oi, _)| seen_titles.contains(&title_identity(&mine[oi].card))) {
                    continue;
                }
                own = found.map(|(oi, _)| oi);
                found.map(|(oi, i)| {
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
                // The same for a playlist's: "ep|playlist|series/episode".
                if key.starts_with("ep|") && key.split_once('/').is_some_and(|(series, _)| !seen_series.insert(series)) {
                    continue;
                }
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
            if shown >= WATCHING_SHOWN && only.as_ref().is_some_and(|o| !o.contains(&identity)) {
                continue;
            }
            if show {
                if let Some(id) = card["tmdb"].as_i64() {
                    // Its own files are in already.
                    for &oi in index.show_titles(id).iter().filter(|&&oi| own != Some(oi)) {
                        let o = &mine[oi];
                        for mut f in o.files.iter().cloned() {
                            f["position"] = positions
                                .get(f["mediaKey"].as_str().unwrap_or(""))
                                .cloned()
                                .unwrap_or(Value::Null);
                            episodes.push(f);
                        }
                    }
                    if let Some(c) = Self::chosen_show(ix, id, pref_value(core, true, id, None).as_deref(), policy) {
                        episodes.extend(
                            self.provider_episodes_cached(ix, c.login, &c.series, &positions),
                        );
                    }
                }
                // Watched from an add-on or a torrent: what comes next can be there too.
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
                if let Some(id) = card["tmdb"].as_i64() { mark_set(core, id, &mut episodes); }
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
            shown += usize::from(core.link.synced(|s| still_watching(s, &profile, &item)));
            out.push(item);
        }
        // Imported places join by time after the positions; saved-only and finished titles aren't Continue watching.
        // They aren't cut by the positions' cap either: the sort below and visible_watching's take decide the 24.
        for show in [false, true] {
            for row in self.titles.imported(core, show) {
                // Completed rows stay for the watchlist's activity; still_watching keeps them out of Continue watching.
                if row["completed"] != true && row["p"].as_i64().unwrap_or(0) <= 0 {
                    continue;
                }
                let identity = row["identity"].as_str().unwrap_or("").to_string();
                if identity.is_empty() || !seen_titles.insert(identity.clone()) {
                    continue;
                }
                out.push(row);
            }
        }
        out.sort_by(|a, b| b["updated_at"].as_i64().unwrap_or(0).cmp(&a["updated_at"].as_i64().unwrap_or(0)));
        out
    }

    /// A show's episodes with an add-on's or torrents among them: those nothing else has, those watched from one, and all of
    /// them when such a version is the show's set source (`set`), which then come first.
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
        let (with_addons, with_torrents) = (self.addons.has(core), core.search.can_play());
        from.retain(|e| if e["origin"] == "torrent" { with_torrents } else { with_addons });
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
            // A phone or TV without a server can't play one.
            if k.torrent() && !core.search.can_play() {
                return None;
            }
            let info = ix.info(k.show, k.tmdb);
            let d = if info.is_none() { details(core, k.show, k.tmdb) } else { None };
            let mut card = title_card(info.as_ref(), d.as_ref(), k.show, k.tmdb);
            // Its page may never have been opened, or TMDB may have nothing: the release name still names the row.
            let fallback = if k.torrent() {
                let (hash, _) = k.hash();
                let mut held = self.opened_torrents.lock().unwrap().get(key).cloned();
                if held.is_none() { held = self.torrents.lock().unwrap().get(key).cloned(); }
                if held.is_none() { held = self.opened_torrents.lock().unwrap().values().find(|t| t.hash.eq_ignore_ascii_case(hash)).cloned(); }
                held.map(|t| t.name).filter(|n| !n.is_empty())
            } else {
                None
            };
            let known_title = card["title"].as_str().filter(|t| !t.is_empty()).map(String::from);
            let title = match known_title {
                Some(t) => t,
                None if k.torrent() => {
                    let title = fallback.unwrap_or_else(|| "Torrent".into());
                    card["title"] = json!(title);
                    title
                }
                // An add-on's stream with no known title stays out of the row, as before.
                None => return None,
            };
            let play = json!({ "url": "", "title": title, "mediaKey": key, "next": [] });
            // Its episodes are put in by `activity`.
            return Some((json!({ "key": key, "card": card, "name": title, "detail": null, "art": card["backdrop"] }), vec![], play));
        }
        let mut parts = key.splitn(3, '|');
        let (kind, uid, id) = (parts.next()?, parts.next()?, parts.next()?);
        let login = ix.logins.iter().position(|l| l.uid == uid)?;
        let l = &ix.logins[login];
        if kind == "movie" {
            let tmdb = ix.film_of(login, id)?;
            let info = ix.info(false, tmdb)?;
            let copy = ix.films(tmdb).into_iter().find(|c| c.login == login && c.stream == id)?;
            let card = info_card(&info, false, copy.quality);
            let play = json!({ "url": format!("{}/movie/{}/{}/{id}.{}", l.url, l.user, l.pass, copy.ext), "title": info.title, "mediaKey": key, "next": [] });
            return Some((
                json!({ "key": key, "card": card, "name": info.title, "detail": null, "art": info.backdrop }),
                vec![],
                play,
            ));
        }
        let (series, _episode) = id.split_once('/')?;
        let (tmdb, name, cover) = ix.show_of(login, series)?;
        let info = tmdb.and_then(|t| ix.info(true, t));
        // Its title is on its way: not under the playlist's name until then.
        if info.is_none() && self.settling(core) {
            return None;
        }
        let title = info
            .as_ref()
            .map(|i| i.title.clone())
            .unwrap_or_else(|| clean_title(&name));
        let q = tmdb.map_or(0, |t| ix.best(true, t));
        let card = info
            .as_ref()
            .map(|i| info_card(i, true, q))
            .unwrap_or_else(|| {
                json!({ "key": format!("series:{uid}:{series}"), "title": title,
            "poster": cover, "show": true, "originalLanguage": Value::Null, "nsfw": false })
            });
        let episodes = self.provider_episodes_cached(ix, login, series, positions);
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
        ix: &Index,
        login: usize,
        series: &str,
        positions: &serde_json::Map<String, Value>,
    ) -> Vec<Value> {
        let l = &ix.logins[login];
        let key = format!("{}|{series}", l.uid);
        let cached = self
            .series
            .lock()
            .unwrap()
            .get(&key)
            .map(|(_, v)| v.clone());
        let info = cached.or_else(|| {
            std::fs::read(self.series_file(l, series))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .map(|v| Arc::new(series::read(&v)))
        });
        info.map(|v| Self::episodes_as_shown(ix, login, series, positions, &v))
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

/// The most panes any device may claim at once, as multiview.rs has it: a phone sends 2, anything else 4.
const MOST_PANES: usize = 4;

/// The device's pane cap, clamped to 1..4; missing or unreadable means four.
fn multiview_max(query: &HashMap<String, String>) -> usize {
    query.get("max").and_then(|v| v.parse::<usize>().ok()).unwrap_or(MOST_PANES).clamp(1, MOST_PANES)
}

/// GET /api/multiview: the capacity read, which reads cached accounts and local rows and asks no provider or server.
fn multiview_capacity(query: &HashMap<String, String>, read: impl FnOnce(usize) -> crate::multiview::Capacity) -> (u16, Value) {
    (200, json!(read(multiview_max(query))))
}

/// The session, cap and panes of POST /api/multiview, or None when the body is not that shape.
fn multiview_ask(body: Option<&[u8]>) -> Option<(String, usize, Vec<crate::multiview::Asked>)> {
    #[derive(Deserialize)]
    struct Ask {
        session: String,
        #[serde(default)]
        max: Option<usize>,
        panes: Vec<crate::multiview::Asked>,
    }
    let ask = body.and_then(|b| serde_json::from_slice::<Ask>(b).ok())?;
    let session_ok = !ask.session.is_empty() && ask.session.len() <= 80 && !ask.session.chars().any(char::is_control);
    if !session_ok || ask.panes.len() > MOST_PANES {
        return None;
    }
    Some((ask.session, ask.max.unwrap_or(MOST_PANES).clamp(1, MOST_PANES), ask.panes))
}

/// The claim answer in the shape the app reads: `reject` puts `why` and its `holder` side by side (the in-use card).
fn multiview_claimed(claimed: crate::multiview::Claimed) -> Value {
    use crate::multiview::{Capacity, Why};
    let accept: Vec<Value> = claimed.accepted.into_iter().map(|a| json!({ "id": a.id, "k": a.key, "source": a.source })).collect();
    let reject: Vec<Value> = claimed.rejected.into_iter().map(|(id, why)| match why {
        Why::Holder(holder) => json!({ "id": id, "why": "holder", "holder": holder }),
        Why::Limit => json!({ "id": id, "why": "limit", "holder": null }),
        Why::Busy => json!({ "id": id, "why": "busy", "holder": null }),
    }).collect();
    let Capacity { panes, limits, note, .. } = claimed.capacity;
    json!({ "accept": accept, "reject": reject, "limits": limits, "panes": panes, "note": claimed.note.or(note) })
}

/// POST /api/multiview: judge and keep the proposed panes; a malformed body is refused before anything is claimed.
fn multiview_claim(body: Option<&[u8]>, claim: impl FnOnce(&str, usize, Vec<crate::multiview::Asked>) -> crate::multiview::Claimed) -> (u16, Value) {
    let Some((session, max, panes)) = multiview_ask(body) else { return (400, json!({ "error": "expected {session, max, panes}" })); };
    (200, multiview_claimed(claim(&session, max, panes)))
}

/// POST /api/multiview/end: releases the session named in {session}; a body without one is refused.
fn multiview_end(body: Option<&[u8]>, release: impl FnOnce(&str)) -> (u16, Value) {
    let session = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).and_then(|v| v["session"].as_str().map(str::to_string));
    let Some(session) = session.filter(|s| !s.is_empty() && s.len() <= 80 && !s.chars().any(char::is_control)) else {
        return (400, json!({ "error": "expected {session}" }));
    };
    release(&session);
    (200, json!({ "ok": true }))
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

/// Whether core may open something of a playlist's only to see what it is: its picture, its size, whether a channel is on.
/// The provider counts what was read as a stream for minutes, also when a press cuts it off, and refuses what was pressed.
/// So with one stream to an account that waits, as finding intros does, for the hours set for it (`reading_time`).
pub(crate) fn may_look(allowed: usize, reading_time: bool) -> bool { allowed > 1 || reading_time }

/// A playlist login for background work, once no device of the account is on it (logins.rs) and the account reports no
/// stream open (gate.rs).
fn background(core: &Core, login: &str, kind: Kind, wait: Duration) -> Option<Lease<'static>> {
    if kind != Kind::Save && !may_look(core.provider.streams_allowed(login), reading_time(core)) { return None; }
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
        // A person asked for a save: a count alone, often our own last stream, doesn't stop it. Nor does it stop a look
        // when all that is counted is the file that was closed last, which goes on for minutes.
        if free || kind == Kind::Save || core.provider.idle_ok(login) || (kind == Kind::Look && crate::logins::only_the_last(core, login)) {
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
pub(crate) fn at_home(base: &str) -> bool {
    if crate::away::is_door(base) { return false; }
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
fn lent(mut v: Value, profile: &str) -> Value {
    // Another device can be on another profile: what someone else watches isn't shown.
    if v.is_object() && v["profile"].as_str().unwrap_or("main") != profile {
        for list in ["watching", "watchlist"] {
            if v[list].is_array() { v[list] = json!([]); }
        }
        if v.get("continuation").is_some() { v["continuation"] = Value::Null; }
        if let Some(rows) = v.get_mut("shelves").and_then(Value::as_array_mut) { rows.retain(|r| !personal::is(r)); }
        for list in ["episodes", "own", "copies"] {
            for row in v.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten() {
                if row.get("position").is_some() { row["position"] = Value::Null; }
            }
        }
    }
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

/// [`Api::watched_of`]'s last answer, and what it was made from.
/// `away`: the shows whose episodes weren't here then, as login and series.
struct Watched { of: u64, index: Arc<Index>, mine: Arc<Vec<Owned>>, away: Vec<(usize, String)>, titles: Arc<Vec<bool>> }

/// For each title whether it was seen to the end: a film in any copy, a show when none of the episodes that are here is left.
/// Specials don't hold a show back, unless they are all there is. `films` and `episodes` are those finished elsewhere.
fn watched_titles(mine: &[Owned], done: &HashSet<&str>, mut films: HashSet<i64>, mut episodes: HashSet<(i64, i64, i64)>) -> Vec<bool> {
    let seen = |f: &Value| f["mediaKey"].as_str().is_some_and(|k| done.contains(k));
    let at = |f: &Value| (f["season"].as_i64().unwrap_or(0), f["episode"].as_i64().unwrap_or(0));
    for o in mine {
        let Some(id) = o.tmdb else { continue };
        for f in o.files.iter().filter(|f| seen(f)) {
            if o.show { let (s, e) = at(f); episodes.insert((id, s, e)); } else { films.insert(id); }
        }
    }
    mine.iter().map(|o| {
        if !o.show { return o.tmdb.is_some_and(|id| films.contains(&id)) || o.files.iter().any(seen); }
        let regular = o.files.iter().any(|f| at(f).0 > 0);
        let here: HashSet<(i64, i64)> = o.files.iter().filter(|f| seen(f)).map(at).collect();
        !o.files.is_empty() && o.files.iter().map(at).filter(|(s, _)| *s > 0 || !regular)
            .all(|(s, e)| here.contains(&(s, e)) || o.tmdb.is_some_and(|id| episodes.contains(&(id, s, e))))
    }).collect()
}

/// How many Continue watching shows.
const WATCHING_SHOWN: usize = 24;

/// Whether Continue watching has this row: neither finished nor taken off since it was last watched.
fn still_watching(synced: &crate::link::Synced, profile: &str, row: &Value) -> bool {
    if row["completed"] == true {
        return false;
    }
    let key = format!("{profile}|{}", row["identity"].as_str().unwrap_or(""));
    let cutoff = synced.shared.get(&("cw".into(), key)).and_then(|v| v["t"].as_i64());
    cutoff.is_none_or(|t| row["updated_at"].as_i64().unwrap_or(0) > t)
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

/// Marks the copies the user set for a show's episodes, one episode's own choice before the show's: they come first
/// (`SourcePolicy::rank_row`), whatever else there is and wherever it was last watched.
fn mark_set(core: &Core, id: i64, episodes: &mut [Value]) {
    core.link.synced(|s| {
        let pref = |k: String| s.shared.get(&("srcpref".to_string(), k)).and_then(Value::as_str);
        let whole = pref(format!("show|{id}"));
        for e in episodes {
            let one = pref(format!("show|{id}|{}|{}", e["season"].as_i64().unwrap_or(0), e["episode"].as_i64().unwrap_or(0)));
            if one.or(whole).is_some_and(|p| pref_matches(p, e["mediaKey"].as_str().unwrap_or(""))) { e["set"] = json!(true); }
        }
    });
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
            // A copy that was set stays the one, and goes on from where another was left.
            if old["set"] == true && e["set"] != true { old["position"] = e["position"].clone(); } else { *old = e; }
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

/// Local files and connected media servers take precedence over a remote file of the same id.
fn measured_home(core: &Core) -> Option<(u64, HashSet<String>)> {
    if !core.link.in_app() { return None; }
    let (bps, mut ids) = core.api.remote_media.measured()?;
    ids.retain(|id| !server_prefix(id));
    if let Some(media) = &core.media {
        for file in media.list_full() { ids.remove(&file.id); }
    }
    Some((bps, ids))
}

/// How long a title runs in seconds: a probed length first, else TMDB's minutes.
fn away_seconds<'a>(rows: impl IntoIterator<Item = &'a Value>, runtime: Option<f64>) -> Option<f64> {
    rows.into_iter().find_map(|r| r["probe"]["duration"].as_f64().filter(|d| *d > 0.0)).or(runtime)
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
    files.extend(core.api.servers.files(core));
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
        && a.anilist == b.anilist
        && a.named == b.named
        && a.unsure == b.unsure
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
        f.guess_year.hash(&mut h);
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
                "url": if server_prefix(&g.id) { format!("/api/direct?k={}", crate::search::enc(&format!("own:{}", g.id))) } else { format!("/media/{}/{}", g.id, crate::search::enc(name).replace('+', "%20")) }, "mediaKey": format!("own:{}", g.id),
                "intro": g.intro, "credits": g.credits, "quality": owned_file_quality(g, name, probes), "sourceName": name, "size": g.size, "added": g.added })
        }).collect();
        let spare = crate::media::spare(&group);
        let title = f.title.clone().unwrap_or_else(|| f.guess_title.clone());
        // Not identified: the year its own name gives, so it still joins a playlist's copy of the same film.
        let year = f.year.or(f.guess_year).map(i64::from);
        let original_language = group.iter().find_map(|g| g.original_language.as_ref().filter(|s| !s.is_empty())).cloned();
        let nsfw = group.iter().any(|g| g.nsfw);
        let card = json!({ "key": format!("own-{key}"), "title": title, "poster": f.poster, "backdrop": f.backdrop, "year": year, "rating": f.rating,
            "overview": f.overview, "tmdb": f.tmdb, "show": show, "genres": f.genres, "originalLanguage": original_language, "nsfw": nsfw, "quality": files.iter().filter_map(|file| file["quality"].as_i64()).max().unwrap_or(0), "added": group.iter().map(|g| g.added).max().unwrap_or(0), "mine": true, "spare": spare });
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
        jellyfin: core.api.servers.revision(core),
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
    let probes = core.api.probes.lock().unwrap();
    let snapshot = Arc::new(build_owned(&files, probes.map()));
    if core.api.owned_debug {
        eprintln!("owned: rebuilt {} files into {} titles in {:.1}ms (fingerprint {:#x}, calls {}, hits {})", files.len(), snapshot.len(),
            started.elapsed().as_secs_f32() * 1000.0, owned_fingerprint(&files, probes.map()),
            core.api.owned_calls.load(Ordering::Relaxed), core.api.owned_hits.load(Ordering::Relaxed));
    }
    drop(probes);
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
/// present in both sources is one hit, not two: the likeliest first (Index::find). With what each counts for besides its
/// name (Index::weigh).
fn search_here(core: &Core, ix: &Index, q: &str) -> (Vec<Value>, Vec<f64>) {
    let owned_list = owned_snapshot(core);
    ix.weigh(&owned_list, q, 120).into_iter().filter_map(|(show, e, weight)| Some((entry_card(&owned_list, show, e)?, weight))).unzip()
}

/// What is here, and with add-ons what TMDB finds besides.
fn search(core: &Core, ix: &Index, q: &str) -> Value {
    let q = q.trim();
    if q.is_empty() {
        return json!([]);
    }
    let mut hits = search_here(core, ix, q).0;
    let free = core.link.synced(|s| crate::free::found(s, q));
    let here: HashSet<Option<i64>> = hits.iter().filter(|c| c["show"] == false).map(|c| c["tmdb"].as_i64()).collect();
    hits.extend(free.into_iter().filter(|c| !here.contains(&c["tmdb"].as_i64())));
    // An add-on may have what no playlist has: TMDB's own finds after those.
    if core.api.addons.has(core) && q.chars().count() > 1 {
        let ask = format!("query={}&include_adult=false", crate::search::enc(q));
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
    Some(core.link.synced(|s| s.playlists.is_empty()) && !other_sources(core))
}

/// Whether there is anything to watch from but playlists: a Jellyfin, an add-on or a server of its own.
fn other_sources(core: &Core) -> bool {
    let server = |k: &str| media_servers::Kind::ALL.iter().any(|kind| {
        let setting = kind.setting();
        k == setting || k.strip_prefix(setting).is_some_and(|rest| rest.starts_with(':'))
    });
    core.link.synced(|s| s.settings.keys().any(|k| server(k))) || core.api.addons.has(core) || !core.link.server_records().is_empty()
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

/// Whether TMDB's answer about a title is here, so [`tmdb`] gives it without waiting (an old one is asked for again behind).
fn tmdb_here(core: &Core, show: bool, id: i64, query: &str) -> bool {
    if core.tmdb_key().is_empty() {
        // Nobody is asked then, or Cinemeta.
        return !core.api.addons.has(core) || core.meta.has_cinemeta(show, id);
    }
    core.meta.has_tmdb(&format!("{}/{id}", if show { "tv" } else { "movie" }), query)
}

/// Whether [`details`] has its answer here.
fn details_here(core: &Core, show: bool, id: i64) -> bool {
    id <= 0 || id >= MADE_UP || tmdb_here(core, show, id, if show { SHOW_QUERY } else { FILM_QUERY })
}

/// What is asked of TMDB about a show, the same everywhere so its answer is kept once.
const SHOW_QUERY: &str = "append_to_response=aggregate_credits,images,content_ratings,recommendations,reviews,external_ids&include_image_language=en,null";

const FILM_QUERY: &str = "append_to_response=credits,images,release_dates,recommendations,reviews&include_image_language=en,null";

/// One import preview as the routes answer it, with when its plan stops being usable.
fn preview_json(p: &import::Preview) -> Value {
    json!({ "plan": p.plan.as_str(), "source": p.source, "expires": p.expires(), "summary": p.summary,
        "warnings": p.warnings, "samples": p.samples, "apply": p.apply })
}

fn plan_id(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    v.get("plan")?.as_str().map(str::trim).filter(|p| !p.is_empty()).map(String::from)
}

/// Playlist additions from an imported plan go through the same validation as the settings form.
struct ApiSink<'a> {
    core: &'a Core,
}

impl import::PlaylistSink for ApiSink<'_> {
    fn add(&self, item: import::PlaylistDraft) -> Result<String, String> {
        let body = json!({ "name": item.name, "kind": item.kind, "url": item.url, "username": item.username,
            "password": item.password, "macAddress": item.mac, "userAgent": item.agent });
        let bytes = serde_json::to_vec(&body).map_err(|_| "That playlist couldn't be sent.".to_string())?;
        let (code, v) = add_playlist(self.core, Some(&bytes));
        if code == 200 {
            Ok(v["uid"].as_str().unwrap_or("").to_string())
        } else {
            Err(v["error"].as_str().unwrap_or("That playlist couldn't be added.").to_string())
        }
    }
}

/// TMDB's details as the title page shows them (the app's `TitleMeta`, with the same requests so the cache is shared).
fn details(core: &Core, show: bool, id: i64) -> Option<Value> {
    if id >= ext_titles::LOCAL_BASE {
        let mut page = core.api.titles.details(show, id)?;
        // An add-on stream request takes the external id here: its IMDb id, else a custom add-on id.
        if page["imdb"].is_null() {
            if let Some((item, _)) = core.api.titles.stream_ref(show, id) {
                if !item.is_empty() { page["imdb"] = json!(item); }
            }
        }
        return Some(page);
    }
    if id <= 0 || id >= MADE_UP {
        return if show { None } else { crate::free::details(id) };
    }
    let o = if show {
        tmdb(core, &format!("tv/{id}"), SHOW_QUERY)?
    } else {
        match tmdb(core, &format!("movie/{id}"), FILM_QUERY) { Some(o) => o, None => return crate::free::details(id) }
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
        "originalTitle": s(&o[if show { "original_name" } else { "original_title" }]),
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
    if id >= ext_titles::LOCAL_BASE {
        return Value::Array(core.api.titles.episodes(id).into_iter().filter(|e| e["season"].as_i64() == Some(n)).collect());
    }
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
    let scores = scores(core, imdb);
    // No answer at all isn't one to remember.
    if !scores.is_null() { scores_known::keep(&core.api.dir, show, id, scores["imdb"].as_str().unwrap_or("")); }
    scores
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

#[cfg(test)]
mod browse_tests {
    use super::*;

    /// A provider's one long address has the login in it, and a refusal says what is wrong.
    #[test]
    fn a_login_is_read_from_its_address_and_a_refusal_says_why() {
        assert_eq!(login_in("http://a.example:8080/get.php?username=me%40x&password=p%26w&type=m3u_plus"), Some(("http://a.example:8080".into(), "me@x".into(), "p&w".into())));
        assert_eq!([login_in("http://a.example/list.m3u?username=a&password=b"), login_in("http://a.example/get.php?username=a"), login_in("http://a.example")], [None, None, None]);
        let said = |v: Value| login_said(&json!({ "user_info": v }));
        assert!(said(json!({ "auth": 1, "status": "Active" })).is_ok() && said(json!({ "auth": "1", "status": "Trial" })).is_ok() && said(json!({ "username": "a" })).is_ok());
        assert!(said(json!({ "auth": 0 })).unwrap_err().contains("password") && said(json!({ "auth": 1, "status": "Expired" })).unwrap_err().contains("expired"));
        assert!(said(json!({ "auth": 1, "status": "Banned" })).is_err() && login_said(&json!([])).is_err());
    }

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
        Info { tmdb, title: title.into(), year: Some(year), ..Default::default() }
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

    fn fixture() -> (Index, Arc<Vec<Owned>>) {
        let made = catalogue::Made::new(vec![login("pl-a"), login("pl-b")]);
        for (id, title, year) in [(1, "Alpha", 2001), (2, "Beta", 2002), (3, "Gamma", 2003)] {
            made.title(false, &info(id, title, year));
        }
        made.copy(false, 0, "s1", 1, 300, 100, "");
        made.copy(false, 0, "s2", 2, 300, 200, "");
        made.copy(false, 1, "s2b", 2, 400, 300, "");
        made.copy(false, 1, "s3", 3, 300, 50, "");
        let owned_list = vec![
            owned_item("Alpha", 2001, Some(1), 999), // same TMDB as provider film 1
            owned_item("Beta", 2002, None, 888),     // matches film 2 by title+year only
            owned_item("Delta", 2004, None, 777),    // server-only
        ];
        (made.index(), Arc::new(owned_list))
    }

    fn all(ix: &Index, owned: &Arc<Vec<Owned>>, playlist: Option<&str>) -> Vec<Value> {
        catalogue_page(ix, owned, &Wanted { playlist, limit: usize::MAX, ..Default::default() }).0
    }

    /// The home server's answer is shown on a device that just signed in, but not what only the server can play.
    #[test]
    fn a_lent_answer_leaves_out_the_servers_own_files() {
        let row = |key: &str, plays: &str| json!({"key": key, "play": {"mediaKey": plays}});
        let library = super::lent(json!({"watching": [row("ep|a|1/2", "ep|a|1/2"), row("own:1", "own:1"), row("ep|a|1/3", "own:2")], "owned": [1, 2], "watchlist": [3]}), "main");
        assert_eq!(library, json!({"watching": [row("ep|a|1/2", "ep|a|1/2")], "owned": [], "watchlist": [3]}));
        let title = super::lent(json!({"episodes": [{"mediaKey": "own:1"}, {"mediaKey": "ep|a|1/2"}], "own": [1], "continuation": row("x", "own:1")}), "main");
        assert_eq!(title, json!({"episodes": [{"mediaKey": "ep|a|1/2"}], "own": [], "continuation": null}));
        assert_eq!(super::lent(json!([row("own:1", "own:1")]), "main"), json!([]));
        let home = json!({"profile": "main", "shelves": [{"id": "for-you-because-5"}, {"id": "trending"}]});
        assert_eq!(super::lent(home.clone(), "main"), home);
        assert_eq!(super::lent(home, "ab")["shelves"], json!([{"id": "trending"}]), "what someone else watched isn't told");
    }

    #[test]
    fn merged_dedupes_by_tmdb_and_title_key() {
        let (ix, owned_list) = fixture();
        let all = all(&ix, &owned_list, None);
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
        let only_b = all(&ix, &owned_list, Some("pl-b"));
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
            let (items, total) = catalogue_page(&ix, &owned_list, &Wanted { scope, q, genre, sort, offset, limit, ..Default::default() });
            json!({ "items": items, "total": total })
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
        assert_eq!(second["total"], 4, "however far on the page is");
        assert_eq!(page("playlists", "", "", "title", 0, 200)["total"], 3);
        assert_eq!(page("all", "", "", "year", 0, 1)["items"][0]["title"], "Delta");
        // Unsorted, your own come after the playlists', and a search by a file's own name doesn't bring a second Beta.
        let names: Vec<String> = all(&ix, &owned_list, None).iter().map(|c| c["title"].as_str().unwrap().into()).collect();
        assert_eq!(names, ["Alpha", "Beta", "Gamma", "Delta"]);
        // Other files: the pairs are made anew.
        let none = Arc::new(Vec::new());
        assert_eq!(all(&ix, &none, None).len(), 3);
        assert!(all(&ix, &none, None).iter().all(|c| c["owned"] == false));
    }

    #[test]
    fn everything_is_found_at_once_the_likeliest_first() {
        let (ix, owned_list) = fixture();
        let find = |q: &str| -> Vec<(String, bool)> {
            ix.find(&owned_list, q, 10).into_iter().filter_map(|(show, e)| entry_card(&owned_list, show, e)).map(|c| (c["title"].as_str().unwrap().to_string(), c["owned"] == true)).collect()
        };
        // By their weights and how their names fit they are in the same order: how an app puts them for the next letter.
        let all = ix.weigh(&owned_list, "a", 10);
        assert!(!all.is_empty() && find("alpha").len() == 1);
        let q = jasktv_engine::search::Query::new("alpha").unwrap();
        let alpha = ix.weigh(&owned_list, "alpha", 10).remove(0).2;
        assert_eq!(all.iter().find(|(_, e, _)| matches!(e, Entry::Listed { info, .. } if info.title == "Alpha")).unwrap().2, alpha, "a weight is the same whatever is typed");
        assert_eq!((q.score("Alpha", None), alpha > ix.weigh(&owned_list, "gamma", 10)[0].2), (Some(90), true), "yours weighs more");
        // One in a playlist and among your files is there once, and is yours; one only among your files is there too.
        assert_eq!(find("beta"), [("Beta".to_string(), true)]);
        assert_eq!(find("DELTA"), [("Delta".to_string(), true)]);
        assert_eq!(find("gama"), find("Gamma"), "a slip");
        assert_eq!(find("gamma").len(), 1);
        assert!(find("zeta").is_empty() && find("  ").is_empty());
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
    fn a_file_nobody_identified_goes_by_its_own_names_year() {
        let mut f = media_file("a", "movie", None, "Alpha", None, None);
        (f.title, f.year, f.guess_title, f.guess_year) = (None, None, "alpha".into(), Some(2001));
        assert_eq!(build_owned(&[f], &HashMap::new())[0].own_key, own_key("Alpha", Some(2001)));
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
    fn a_show_is_watched_when_no_episode_that_is_here_is_left() {
        let show = |tmdb: Option<i64>, eps: &[(i64, i64, &str)]| Owned {
            files: eps.iter().map(|(s, e, k)| json!({ "season": s, "episode": e, "mediaKey": k })).collect(),
            ..owned("Show", true, tmdb, &[])
        };
        let film = |tmdb: Option<i64>, key: &str| Owned { files: vec![json!({ "mediaKey": key })], ..owned("Film", false, tmdb, &[]) };
        let mine = vec![
            film(Some(1), "own:a"), film(Some(1), "own:a4k"), film(None, "own:b"), film(Some(2), "own:c"), film(Some(3), "own:d"),
            // Two copies of the second episode, a special nobody watched.
            show(Some(10), &[(1, 1, "own:e1"), (1, 2, "own:e2"), (1, 2, "own:e2b"), (0, 1, "own:s")]),
            show(Some(11), &[(1, 1, "own:f1"), (1, 2, "own:f2")]),
            show(Some(12), &[(0, 1, "own:g")]),
            show(None, &[(1, 1, "own:h")]),
            show(Some(13), &[]),
        ];
        let done: HashSet<&str> = ["own:a", "own:b", "own:e1", "own:e2b", "own:f1", "own:h"].into();
        let got = |films: &[i64], eps: &[(i64, i64, i64)]| watched_titles(&mine, &done, films.iter().copied().collect(), eps.iter().copied().collect());
        assert_eq!(got(&[], &[]), [true, true, true, false, false, true, false, false, true, false]);
        // The film and the last episode seen from a playlist.
        assert_eq!(got(&[2], &[(11, 1, 2), (99, 0, 1)]), [true, true, true, true, false, true, true, false, true, false]);
        assert_eq!(got(&[], &[(12, 0, 1)])[7], true, "specials count where there is nothing else");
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
mod home_no_wait_tests {
    use super::*;

    fn bare_index() -> Arc<Index> {
        Arc::new(catalogue::Made::new(vec![]).index())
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

    /// Which is what decides whether a title's page waits for a playlist.
    #[test]
    fn a_shows_episodes_are_here_once_they_were_read() {
        let (api, dir) = api_no_index("series-here");
        let login = |uid: &str| Login { uid: uid.into(), url: "http://p.example".into(), user: uid.into(), pass: String::new(), agent: String::new(), name: uid.into() };
        let ix = catalogue::Made::new(vec![login("one"), login("two")]).index();
        assert!(!api.series_here(&ix, 0, "7"));
        let file = api.series_file(&ix.logins[0], "7");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{}").unwrap();
        assert!(api.series_here(&ix, 0, "7"));
        assert!(!api.series_here(&ix, 1, "7") && !api.series_here(&ix, 0, "8"), "another login's, or another show's, are not");
        api.series.lock().unwrap().insert("two|8".into(), (Instant::now(), Arc::new(vec![])));
        assert!(api.series_here(&ix, 1, "8"), "held in memory");
        assert!(api.series_here(&ix, 9, "7"), "nobody to ask");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Finished on another device: the show counts as soon as this one has its episodes, not before something else is finished.
    #[test]
    fn a_show_finished_from_a_playlist_is_watched_once_its_episodes_are_here() {
        let (api, dir) = api_no_index("watched");
        let login = Login { uid: "one".into(), url: "http://p.example".into(), user: "one".into(), pass: String::new(), agent: String::new(), name: "one".into() };
        let made = catalogue::Made::new(vec![login]);
        made.copy(true, 0, "7", 10, 0, 0, "Show");
        made.copy(false, 0, "f", 20, 0, 0, "Film");
        let ix = Arc::new(made.index());
        let card = |show: bool, tmdb: i64, files: Value| Owned { card: json!({}), show, tmdb: Some(tmdb), own_key: String::new(), title_lower: String::new(), files: files.as_array().unwrap().clone() };
        let mine = Arc::new(vec![
            card(true, 10, json!([{ "season": 1, "episode": 1, "mediaKey": "own:1" }, { "season": 1, "episode": 2, "mediaKey": "own:2" }])),
            card(false, 20, json!([{ "mediaKey": "own:3" }])),
        ]);
        let at = |keys: &[(&str, i64)]| keys.iter().map(|(k, p)| (k.to_string(), json!({ "p": p, "d": 100 }))).collect::<serde_json::Map<_, _>>();
        let seen = |p: &serde_json::Map<String, Value>| api.watched_of(p, &ix, &mine).to_vec();
        let both = at(&[("own:1", 99), ("ep|one|7/12", 99), ("movie|one|f", 99)]);
        assert_eq!(seen(&both), [false, true]);
        let file = api.series_file(&ix.logins[0], "7");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, json!({ "episodes": { "1": [{ "id": "11", "episode_num": 1, "season": 1, "title": "a" }, { "id": "12", "episode_num": 2, "season": 1, "title": "b" }] } }).to_string()).unwrap();
        assert_eq!(seen(&both), [true, true], "its episodes came");
        assert_eq!(seen(&at(&[("own:1", 99), ("ep|one|7/12", 50), ("movie|one|f", 50)])), [false, false], "part of the way isn't the end");
        let _ = std::fs::remove_dir_all(dir);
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
    use std::io::{Read, Write};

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

    #[test]
    fn a_one_stream_login_lets_the_player_follow_the_redirect_without_a_probe() {
        let provider = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        provider.set_nonblocking(true).unwrap();
        let address = format!("http://{}/movie/u/p/1.mkv", provider.local_addr().unwrap());
        let api = Api::new(std::env::temp_dir().join(format!("jasktv-redirect-limit-{}", std::process::id())));
        let touched = std::sync::atomic::AtomicBool::new(false);
        let done = std::sync::atomic::AtomicBool::new(false);
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Ordering::SeqCst) {
                    if let Ok((mut c, _)) = provider.accept() {
                        touched.store(true, Ordering::SeqCst);
                        let mut buf = [0u8; 4096];
                        let _ = std::io::Read::read(&mut c, &mut buf);
                        let _ = std::io::Write::write_all(&mut c, b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/9\r\nContent-Length: 1\r\n\r\n");
                        done.store(true, Ordering::SeqCst);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let to = api.resolved_url(&address, None, Some("login-a"), true, 1, |_, _| panic!("a one-stream login must not probe"));
            stop.store(true, Ordering::SeqCst);
            assert_eq!(to, address, "the player gets the provider URL and follows its redirect itself");
        });
        assert!(!touched.load(Ordering::SeqCst) && !done.load(Ordering::SeqCst), "no provider connection was opened");
        assert!(api.known_redirect(&address).is_none());
    }

    #[test]
    fn a_look_that_really_opens_media_is_told_and_not_asked_again() {
        let provider = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        provider.set_nonblocking(true).unwrap();
        let address = format!("http://{}/movie/u/p/1.mkv", provider.local_addr().unwrap());
        let api = Api::new(std::env::temp_dir().join(format!("jasktv-redirect-count-{}", std::process::id())));
        let connections = std::sync::atomic::AtomicUsize::new(0);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let told = std::cell::RefCell::new(Vec::<(String, Duration)>::new());
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Ordering::SeqCst) {
                    if let Ok((mut c, _)) = provider.accept() {
                        connections.fetch_add(1, Ordering::SeqCst);
                        let mut buf = [0u8; 4096];
                        let _ = std::io::Read::read(&mut c, &mut buf);
                        let _ = std::io::Write::write_all(&mut c, b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/9\r\nContent-Length: 1\r\n\r\n.");
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let first = api.resolved_url(&address, None, Some("login-a"), true, 2, |login, held| told.borrow_mut().push((login.to_string(), held)));
            assert_eq!(first, address);
            let second = api.resolved_url(&address, None, Some("login-a"), true, 2, |login, held| told.borrow_mut().push((login.to_string(), held)));
            assert_eq!(second, address);
            stop.store(true, Ordering::SeqCst);
        });
        assert_eq!(connections.load(Ordering::SeqCst), 1, "the straight host is remembered");
        let told = told.into_inner();
        assert_eq!(told.len(), 1, "the one media connection that opened is accounted once");
        assert_eq!(told[0].0, "login-a");
    }

    /// A signed-in core with one M3U playlist in its synced records, so login keys and its device id are known.
    fn signed_core(dir: &Path, uid: &str, url: &str) -> Arc<Core> {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        let saved = json!({
            "access_secret": "test-secret", "server": "https://account.example.invalid", "token": "jt1.test.token",
            "device_id": "device-1", "email": "tv@example.invalid", "account_key": jasktv_engine::crypto::key_to_text(&[7u8; 32]),
            "record_rev": 0, "tag": "tagtag12"
        });
        std::fs::write(dir.join("state.json"), saved.to_string()).unwrap();
        let mut pls = serde_json::Map::new();
        pls.insert(uid.to_string(), json!({ "kind": "M3U", "url": url, "username": "u", "name": "P", "enabled": true }));
        std::fs::write(dir.join("synced.json"), json!({ "profiles": true, "reminders": true, "pl": pls }).to_string()).unwrap();
        let link = crate::link::Link::load(dir.join("state.json"), "https://account.example.invalid", 0, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("cache/provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("cache/core.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache/guides"));
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let images = Arc::new(crate::images::Images::new(dir.join("cache/images"), 0));
        let search = crate::search::Search::new(crate::Config::default(), services.clone());
        let core = Arc::new(crate::Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: vec![],
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images,
            meta: Arc::new(crate::meta::Meta::new(dir.join("cache/meta"))),
            anime: crate::anime::Anime::nobody(&dir.join("cache/meta/anilist")),
            library: None, media: None, api: Api::new(dir.join("cache/api")),
        });
        core.api.hold(&core);
        core
    }

    #[test]
    fn a_blocked_play_probe_is_a_409_with_the_holder() {
        let tag = std::process::id();
        let dir = std::env::temp_dir().join(format!("jasktv-probe-409-{tag}"));
        let core = signed_core(&dir, "plprobe", &format!("http://p-probe-{tag}.invalid"));
        let key = "movie|plprobe|1";
        let body = json!({ "device": "tv-1", "name": "TV", "open": [{
            "id": "player", "kind": "play", "playlist": "plprobe", "key": key, "title": "Dune", "detail": "",
            "paused": null, "live": false, "who": {}, "art": null
        }] });
        assert_eq!(crate::logins::used(&core, Some(body.to_string().as_bytes())).0, 200);
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let c = core.clone();
        let served = std::thread::spawn(move || {
            let request = server.recv().unwrap();
            let mut q = HashMap::new();
            q.insert("k".to_string(), key.to_string());
            q.insert("play".to_string(), "1".to_string());
            c.api.probe_reply(request, &q);
        });
        let url = format!("http://{addr}/api/probe?k={}&play=1", crate::search::enc(key));
        let (code, v) = match ureq::get(&url).call() {
            Ok(r) => (r.status(), r.into_json::<Value>().unwrap_or(Value::Null)),
            Err(ureq::Error::Status(code, r)) => (code, r.into_json::<Value>().unwrap_or(Value::Null)),
            Err(e) => panic!("probe request failed: {e}"),
        };
        served.join().unwrap();
        assert_eq!(code, 409, "the player is asked who is watching instead of a bare 404: {v}");
        assert_eq!(v["error"], "in use");
        assert_eq!(v["holder"]["device"], "tv-1");
        assert_eq!(v["holder"]["title"], "Dune");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_direct_open_leaves_no_play_row_on_the_login() {
        let tag = std::process::id();
        let dir = std::env::temp_dir().join(format!("jasktv-direct-dead-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = super::position_tests::test_core(&dir);
        let url = format!("http://p-dead-{tag}.invalid");
        core.link.put_record("pl", "pldead", json!({ "kind": "M3U", "url": url, "username": "u", "name": "P", "enabled": true })).unwrap();
        let key = "movie|pldead|missing";
        let login = core.api.login_of_key(&core, key).unwrap();
        let request = tiny_http::Request::from(tiny_http::TestRequest::new()
            .with_path(&format!("/api/direct?k={}", crate::search::enc(key)))
            .with_remote_addr("127.0.0.1:23456".parse().unwrap()));
        core.api.direct(&core, request, key, false, "", false);
        assert!(GATE.play_age(&login, key).is_none(), "a 404 key leaves no phantom play row");
        let other = Player::Near(Some("127.0.0.2".parse().unwrap()));
        assert!(GATE.play_checked(&login, "movie|pldead|next", other, 1, false).is_some(), "another player may take the free login");
        GATE.heard(&login, "movie|pldead|next", true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tv_hand_on_that_cannot_resolve_leaves_no_play_row() {
        let tag = std::process::id();
        let dir = std::env::temp_dir().join(format!("jasktv-fortv-dead-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = super::position_tests::test_core(&dir);
        let url = format!("http://p-tv-{tag}.invalid");
        core.link.put_record("pl", "pltv", json!({ "kind": "M3U", "url": url.clone(), "username": "u", "name": "P", "enabled": true })).unwrap();
        let login_row = Login { uid: "pltv".into(), url: "http://p-tv.invalid".into(), user: "u".into(), pass: String::new(), agent: String::new(), name: "P".into() };
        let made = catalogue::Made::new(vec![login_row]);
        *core.api.index.write().unwrap() = Some(Arc::new(made.index()));
        let key = "movie|pltv|missing";
        let login = core.api.login_of_key(&core, key).unwrap();
        assert!(core.api.for_tv(&core, key, None).is_none(), "an unknown key resolves to nothing");
        assert!(GATE.play_age(&login, key).is_none(), "and leaves no phantom play row");
        let other = Player::Near(Some("127.0.0.2".parse().unwrap()));
        assert!(GATE.play_checked(&login, "movie|pltv|next", other, 1, false).is_some(), "another player may take the free login");
        GATE.heard(&login, "movie|pltv|next", true);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod catalogue_wait_tests {
    use super::*;

    #[test]
    fn the_catalogue_loop_rests_until_the_vod_lists_move() {
        let dir = std::env::temp_dir().join(format!("jasktv-catalogue-wait-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = super::position_tests::test_core(&dir);
        let p = core.provider.clone();
        let seen = p.vod_version();
        let (tx, rx) = std::sync::mpsc::channel();
        *core.api.catalogue_rest.lock().unwrap() = Some((
            std::collections::VecDeque::from([Duration::from_millis(1200), Duration::from_secs(5)]),
            tx,
        ));
        let running = {
            let core = core.clone();
            std::thread::spawn(move || {
                let api = core.api.clone();
                api.run(core);
            })
        };
        match rx.recv_timeout(Duration::from_secs(3)).expect("the catalogue loop entered its quiet wait") {
            RestEvent::Entered(wait) => assert_eq!(wait, Duration::from_millis(1200)),
            RestEvent::Done(..) => panic!("the catalogue loop finished before entering its quiet wait"),
        }
        let noisy = p.clone();
        let noise = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            noisy.spurious_vod_wake_for_test();
        });
        let (quiet, quiet_now, checks) = match rx.recv_timeout(Duration::from_secs(3)).expect("the quiet wait ended") {
            RestEvent::Done(elapsed, now, checks) => (elapsed, now, checks),
            RestEvent::Entered(_) => panic!("the catalogue loop entered another wait before the first ended"),
        };
        noise.join().unwrap();
        assert_eq!(quiet_now, seen, "nothing changed during the quiet wait");
        assert!(quiet >= Duration::from_millis(1100), "the catalogue loop's wait ended early after {quiet:?}");
        assert_eq!(checks, 1, "the catalogue loop's quiet wait checked {checks} times, not once");
        match rx.recv_timeout(Duration::from_secs(2)).expect("the catalogue loop rested again") {
            RestEvent::Entered(wait) => assert_eq!(wait, Duration::from_secs(5)),
            RestEvent::Done(..) => panic!("the catalogue loop stopped before its second rest"),
        }
        let other = p.clone();
        let mover = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            other.vod_moved_for_test();
        });
        let (elapsed, now) = match rx.recv_timeout(Duration::from_secs(2)).expect("the VOD move woke the wait") {
            RestEvent::Done(elapsed, now, _) => (elapsed, now),
            RestEvent::Entered(_) => panic!("the catalogue loop entered another wait instead of waking"),
        };
        mover.join().unwrap();
        assert_eq!(now, seen + 1, "the catalogue loop woke on the moved lists");
        assert!(elapsed < Duration::from_millis(200), "the move took {elapsed:?} to wake the catalogue loop");
        rx.recv_timeout(Duration::from_secs(1)).expect_err("the catalogue loop stopped after the test's waits");
        running.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
pub(crate) mod position_tests {
    use super::*;

    /// A core over `dir` with nothing in it: no playlists, no library, no account.
    pub(crate) fn test_core(dir: &Path) -> Arc<Core> {
        let link = crate::link::Link::load(dir.join("jasktv-core-state.json"), "", 7000, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("cache/provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("cache/core.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache/guides"));
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let images = Arc::new(crate::images::Images::new(dir.join("cache/images"), 0));
        let search = crate::search::Search::new(crate::Config::default(), services.clone());
        Arc::new(crate::Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: vec![],
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images,
            meta: Arc::new(crate::meta::Meta::new(dir.join("cache/meta"))),
            anime: crate::anime::Anime::nobody(&dir.join("cache/meta/anilist")),
            library: None, media: None, api: Api::new(dir.join("cache/api")),
        })
    }

    #[test]
    fn upstream_styled_redirect_look_leaves_a_one_stream_logins_only_stream_alone() {
        let dir = std::env::temp_dir().join(format!("jasktv-upstream-limit-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = test_core(&dir);
        let provider = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        provider.set_nonblocking(true).unwrap();
        let address = format!("http://{}/movie/u/p/1.mkv", provider.local_addr().unwrap());
        let touched = std::sync::atomic::AtomicBool::new(false);
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Ordering::SeqCst) {
                    if let Ok((mut c, _)) = provider.accept() {
                        touched.store(true, Ordering::SeqCst);
                        let mut buf = [0u8; 4096];
                        let _ = std::io::Read::read(&mut c, &mut buf);
                        let _ = std::io::Write::write_all(&mut c, b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/9\r\nContent-Length: 1\r\n\r\n.");
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let to = core.api.redirected_counted(&core, &address, None, Some("login-a"));
            stop.store(true, Ordering::SeqCst);
            assert_eq!(to, address, "the real open follows the redirect itself");
        });
        assert!(!touched.load(Ordering::SeqCst), "no separate media GET on the one-stream login");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torrent_film_left_after_forty_seconds_is_in_continue_watching_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("jasktv-torrent-watching-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let made = catalogue::Made::new(vec![]);
        made.title(false, &Info { tmdb: 7, title: "Torrent Film".into(), year: Some(2020), poster: Some("https://i.example/poster.jpg".into()), ..Default::default() });
        let ix = Arc::new(made.index());
        let key = "tor|movie:7|0123456789abcdef0123456789abcdef01234567";
        let d: i64 = (2 * 3600 + 54 * 60 + 33) * 1000;
        let body = json!({ "key": key, "p": 40_000, "d": d, "final": true }).to_string();
        let library = |core: &Arc<Core>| -> Value {
            let mut v = Value::Null;
            // First ask may be a saved view; the second is this core's own answer.
            for _ in 0..2 { v = core.api.handle(core, &["library"], &HashMap::new(), None).unwrap().1; }
            v
        };
        let row = |v: &Value| v["watching"].as_array().and_then(|a| a.iter().find(|r| r["play"]["mediaKey"].as_str() == Some(key))).cloned();
        let core = test_core(&dir);
        *core.api.index.write().unwrap() = Some(ix.clone());
        // Only a torrent key is asked about; a key that isn't one gets no figures and no request anywhere.
        let mut q = HashMap::from([("k".to_string(), "movie|one|1".to_string())]);
        let (code, v) = core.api.handle(&core, &["torrent", "stats"], &q, None).unwrap();
        assert_eq!((code, v["found"].as_bool()), (200, Some(false)));
        q.insert("k".into(), key.into());
        let (code, v) = core.api.handle(&core, &["torrent", "stats"], &q, None).unwrap();
        assert_eq!((code, v["found"].as_bool()), (200, Some(false)), "nothing runs this torrent in the test");
        assert_eq!(core.api.handle(&core, &["position"], &HashMap::new(), Some(body.as_bytes())).unwrap().0, 200);
        let v = library(&core);
        let got = row(&v).expect("a torrent film watched for 40 s is in Continue watching");
        assert_eq!((got["card"]["title"].as_str(), got["card"]["poster"].as_str()), (Some("Torrent Film"), Some("https://i.example/poster.jpg")));
        assert_eq!((got["play"]["mediaKey"].as_str(), got["play"]["start"].as_i64()), (Some(key), Some(40_000)));
        assert_eq!(got["left"].as_str(), Some("2h 53m left"));
        assert!(got["progress"].as_f64().unwrap() > 0.0 && got["updated_at"].as_i64().unwrap() > 0 && got["state"].as_str() == Some("in_progress"));
        // A restart: new core and Api over the same state; the row and its place are still there.
        drop(core);
        let core = test_core(&dir);
        *core.api.index.write().unwrap() = Some(ix);
        let v = library(&core);
        let got = row(&v).expect("the torrent film is still in Continue watching after a restart");
        assert_eq!((got["card"]["title"].as_str(), got["play"]["start"].as_i64()), (Some("Torrent Film"), Some(40_000)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torrent_row_with_no_catalogue_title_is_named_by_its_release() {
        let dir = std::env::temp_dir().join(format!("jasktv-torrent-release-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ix = Arc::new(catalogue::Made::new(vec![]).index());
        let key = "tor|movie:99|abcdef0123456789abcdef0123456789abcdef01";
        let core = test_core(&dir);
        *core.api.index.write().unwrap() = Some(ix);
        core.api.opened_torrents.lock().unwrap().insert(key.into(), sources::Torrent {
            link: format!("magnet:?xt=urn:btih:{}", &key.rsplit('|').next().unwrap()), name: "Film.2020.1080p.mkv".into(),
            hash: key.rsplit('|').next().unwrap().into(), ..Default::default()
        });
        let body = json!({ "key": key, "p": 40_000, "d": 10_473_000 }).to_string();
        assert_eq!(core.api.handle(&core, &["position"], &HashMap::new(), Some(body.as_bytes())).unwrap().0, 200);
        let mut v = Value::Null;
        for _ in 0..2 { v = core.api.handle(&core, &["library"], &HashMap::new(), None).unwrap().1; }
        let row = v["watching"].as_array().and_then(|a| a.iter().find(|r| r["play"]["mediaKey"].as_str() == Some(key)));
        let row = row.expect("a torrent without a catalogue title is still in Continue watching");
        assert_eq!(row["card"]["title"].as_str(), Some("Film.2020.1080p.mkv"));
        assert_eq!(row["play"]["title"].as_str(), Some("Film.2020.1080p.mkv"));
        let _ = std::fs::remove_dir_all(&dir);
    }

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
    #[test]
    fn introdb_is_only_considered_for_playlist_films_never_own_files_or_episodes() {
        let dir = std::env::temp_dir().join(format!("jasktv-intro-target-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let api = Api::new(dir.join("api"));
        let login = Login { uid: "one".into(), url: "http://p.example".into(), user: "one".into(), pass: String::new(), agent: String::new(), name: "one".into() };
        let made = catalogue::Made::new(vec![login]);
        made.copy(false, 0, "f", 77, 0, 0, "Film");
        *api.index.write().unwrap() = Some(Arc::new(made.index()));
        assert_eq!(api.intro_target("movie|one|f").map(|t| (t.0, t.1)), Some((false, 77)));
        assert!(api.intro_target("own:plex-1").is_none(), "own files are never looked up");
        assert!(api.intro_target("ep|one|7/1").is_none(), "episode numbering is not known to agree with TVDB");
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct RecordingAdapter(Arc<Mutex<Vec<(String, i64, bool)>>>);
    impl media_servers::ServerAdapter for RecordingAdapter {
        fn kind(&self) -> media_servers::Kind { media_servers::Kind::Plex }
        fn refresh(&self, _core: &Core, _conn: &media_servers::Connection) -> Result<media_servers::Catalog, String> { Ok(Default::default()) }
        fn headers(&self, _core: &Core, _conn: &media_servers::Connection) -> Vec<(String, String)> { Vec::new() }
        fn stream_url(&self, _core: &Core, _conn: &media_servers::Connection, _item: &str) -> (String, bool) { unreachable!() }
        fn image_url(&self, _conn: &media_servers::Connection, _id: &str) -> String { unreachable!() }
        fn report(&self, _core: &Core, _conn: &media_servers::Connection, id: &str, ms: i64, final_: bool) {
            self.0.lock().unwrap().push((id.to_string(), ms, final_));
        }
        fn action(&self, _core: &Core, _action: &str, _body: Option<&[u8]>) -> (u16, Value) { unreachable!() }
    }

    #[test]
    fn a_server_file_position_reaches_its_server_and_a_newer_server_position_reaches_positions() {
        let dir = std::env::temp_dir().join(format!("jasktv-server-position-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = test_core(&dir);
        let seen = Arc::new(Mutex::new(Vec::new()));
        core.api.servers.register(Arc::new(RecordingAdapter(seen.clone())));
        let key = media_servers::Kind::Plex.setting();
        core.link.put_record("st", key, json!({ "base": "http://plex.test", "token": "t", "user": "u", "name": "Plex" })).unwrap();
        let c = media_servers::connections(&core.link, media_servers::Kind::Plex).into_iter().next().unwrap();
        let catalog = |positions: serde_json::Map<String, Value>| media_servers::Catalog {
            connection: Some(c.clone()),
            files: vec![crate::media::MediaFile { id: "plex-id1".into(), path: "Film.mkv".into(), title: Some("Film".into()), kind: "movie".into(), tmdb: Some(7), ..Default::default() }],
            positions,
            error: None,
            refreshed: Some(1),
        };
        {
            let mut held = core.api.servers.catalog.write().unwrap();
            core.api.servers.install_catalog_locked(&mut held, &c, catalog(Default::default()));
        }
        let ix = crate::api::catalogue::Made::new(vec![]).index();
        core.api.save_position(&core, &ix, &json!({ "key": "own:plex-id1", "p": 5000, "d": 60000, "final": true })).unwrap();
        assert_eq!(*seen.lock().unwrap(), [("id1".to_string(), 5000, true)], "the position was not reported to the Plex adapter");
        let local_t = core.link.synced(|s| s.positions.get("main|own:plex-id1").and_then(|p| p["t"].as_i64())).expect("position kept");
        let mut newer = serde_json::Map::new();
        newer.insert("own:plex-id1".into(), json!({ "p": 9000, "d": 60000, "t": local_t + 10_000_000 }));
        {
            let mut held = core.api.servers.catalog.write().unwrap();
            core.api.servers.install_catalog_locked(&mut held, &c, catalog(newer));
        }
        assert_eq!(core.api.positions(&core).get("own:plex-id1").unwrap()["p"], 9000, "a newer server position should reach positions");
        let mut older = serde_json::Map::new();
        older.insert("own:plex-id1".into(), json!({ "p": 1000, "d": 60000, "t": 1 }));
        {
            let mut held = core.api.servers.catalog.write().unwrap();
            core.api.servers.install_catalog_locked(&mut held, &c, catalog(older));
        }
        assert_eq!(core.api.positions(&core).get("own:plex-id1").unwrap()["p"], 5000, "an older server position must not replace the local one");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The device's IntroDB switch stops the lookup, and without it a missing intro is asked of IntroDB as before.
    #[test]
    fn introdb_is_not_asked_when_the_device_switch_is_off() {
        let _one = super::introdb::lock_tests();
        let dir = std::env::temp_dir().join(format!("jasktv-introdb-switch-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = test_core(&dir);
        let local = core.api.titles.put(false, "tt1234567", json!({ "id": "tt1234567", "type": "movie", "name": "Film" })).unwrap();
        let login = Login { uid: "one".into(), url: "http://p.example".into(), user: "one".into(), pass: String::new(), agent: String::new(), name: "one".into() };
        let made = catalogue::Made::new(vec![login]);
        made.title(false, &Info { tmdb: local, title: "Film".into(), ..Default::default() });
        made.copy(false, 0, "f", local, 0, 0, "Film");
        *core.api.index.write().unwrap() = Some(Arc::new(made.index()));
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let asked = seen.clone();
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                let url = r.url().to_string();
                let good = url == "/segments?imdb_id=tt1234567&is_movie=true";
                asked.lock().unwrap().push(url);
                let reply = if good {
                    tiny_http::Response::from_string(r#"{"intro":{"start_ms":1500,"end_ms":3000}}"#)
                } else {
                    tiny_http::Response::from_string("{}").with_status_code(404)
                };
                let _ = r.respond(reply);
            }
        });
        super::introdb::with_test_base(&base, || {
            let q = HashMap::from([("k".to_string(), "movie|one|f".to_string()), ("introdb".to_string(), "0".to_string())]);
            let (code, v) = core.api.handle(&core, &["skips"], &q, None).unwrap();
            assert_eq!(code, 200);
            assert!(v["intro"].is_null(), "with IntroDB off it is not asked: {v}");
            assert!(seen.lock().unwrap().is_empty(), "no lookup was sent");
            let q = HashMap::from([("k".to_string(), "movie|one|f".to_string())]);
            let (code, v) = core.api.handle(&core, &["skips"], &q, None).unwrap();
            assert_eq!(code, 200);
            assert_eq!(v["intro"], json!([1.5, 3.0]), "on by default: {v}");
            assert_eq!(*seen.lock().unwrap(), vec!["/segments?imdb_id=tt1234567&is_movie=true".to_string()]);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod torrent_stats_tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jasktv-tstats-{tag}-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn core_at(dir: &Path, cfg: crate::Config) -> Arc<Core> {
        let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("shared"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
        let images = Arc::new(crate::images::Images::new(dir.join("images"), 0));
        let meta = Arc::new(crate::meta::Meta::new(dir.join("meta")));
        let anime = crate::anime::Anime::nobody(&dir.join("anime"));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let search = crate::search::Search::new(cfg, services.clone());
        let api = crate::api::Api::new(dir.join("api"));
        Arc::new(Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: Vec::new(),
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images, meta, anime, library: None, media: None, api,
        })
    }

    fn config(prowlarr: &str, torrserver: &str) -> crate::Config {
        crate::Config {
            prowlarr_url: prowlarr.into(), prowlarr_key: if prowlarr.is_empty() { String::new() } else { "test-key".into() },
            torrserver_url: torrserver.into(), torrent_cache_gb: 0.0, image_cache_gb: 0.0,
            ..Default::default()
        }
    }

    fn cinemeta(dir: &Path, id: i64, imdb: &str) {
        let meta = dir.join("meta");
        std::fs::create_dir_all(&meta).unwrap();
        let mut ids = serde_json::Map::new();
        ids.insert(format!("movie:{id}"), json!(imdb));
        std::fs::write(meta.join("cinemeta-ids.json"), serde_json::to_vec(&Value::Object(ids)).unwrap()).unwrap();
        let key = format!("cinemeta meta/movie/{imdb}.json");
        let body = json!({ "meta": { "id": imdb, "type": "movie", "name": "Film", "year": "2020", "imdb_id": imdb,
            "poster": "https://img.example/p.jpg", "background": "https://img.example/b.jpg", "description": "About it.",
            "released": "2020-01-01T00:00:00.000Z", "releaseInfo": "2020", "imdbRating": "7.5", "runtime": "100 min", "genres": ["Drama"], "videos": [] } });
        std::fs::write(meta.join(format!("{:x}.json", Sha256::digest(key.as_bytes()))), serde_json::to_vec(&body).unwrap()).unwrap();
    }

    #[test]
    fn a_continue_watching_addon_stream_needs_a_known_title_not_the_torrent_fallback() {
        let dir = temp_dir("addon-title");
        let core = core_at(&dir, crate::Config::default());
        *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
        let key = "add|someaddon|movie:99|0.abc.def";
        let body = json!({ "key": key, "p": 40_000, "d": 10_473_000 }).to_string();
        assert_eq!(core.api.handle(&core, &["position"], &HashMap::new(), Some(body.as_bytes())).unwrap().0, 200);
        let mut v = Value::Null;
        for _ in 0..2 { v = core.api.handle(&core, &["library"], &HashMap::new(), None).unwrap().1; }
        let got = v["watching"].as_array().and_then(|a| a.iter().find(|r| r["play"]["mediaKey"].as_str() == Some(key)));
        assert!(got.is_none(), "an add-on's stream with no known title is not put in the row as Torrent: {got:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_after_key_asks_for_the_torrent_it_opened_not_the_old_hash_in_its_key() {
        let real = "1111111111111111111111111111111111111111";
        let old = "2222222222222222222222222222222222222222";
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let h = real.to_string();
        std::thread::spawn(move || for mut r in server.incoming_requests() {
            use std::io::Read;
            let mut body = String::new();
            let _ = r.as_reader().read_to_string(&mut body);
            let list = r.method().as_str() == "POST" && r.url() == "/torrents"
                && serde_json::from_str::<Value>(&body).ok().is_some_and(|v| v["action"] == "list");
            if !list {
                let _ = r.respond(tiny_http::Response::from_string("{}").with_status_code(404));
                continue;
            }
            let answer = json!([{ "hash": h, "title": "Other.mkv", "stat": 3, "loaded_size": 1_000_000_000u64,
                "torrent_size": 2_000_000_000u64, "download_speed": 700_000.0, "active_peers": 2, "total_peers": 8 }]);
            let _ = r.respond(tiny_http::Response::from_string(answer.to_string()));
        });
        let dir = temp_dir("after");
        let core = core_at(&dir, config("", &base));
        let key = format!("tor|movie:77|after.{old}");
        core.api.opened_torrents.lock().unwrap().insert(key.clone(), super::sources::Torrent {
            link: format!("magnet:?xt=urn:btih:{real}"), name: "Other.mkv".into(), hash: real.into(), ..Default::default()
        });
        let q = HashMap::from([("k".to_string(), key)]);
        let (code, v) = core.api.handle(&core, &["torrent", "stats"], &q, None).unwrap();
        assert_eq!((code, v["found"].as_bool()), (200, Some(true)), "the old hash in after.<old> isn't what is running");
        assert_eq!(v["speed"].as_f64(), Some(700_000.0));
        assert_eq!((v["name"].as_str(), v["have"].as_u64()), (Some("Other.mkv"), Some(1_000_000_000)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_addon_stream_that_falls_back_to_a_torrent_is_asked_about_as_that_torrent() {
        let hash = "abcdef0123456789abcdef0123456789abcdef01";
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let h = hash.to_string();
        std::thread::spawn(move || for mut r in server.incoming_requests() {
            use std::io::Read;
            let url = r.url().to_string();
            let mut body = String::new();
            let _ = r.as_reader().read_to_string(&mut body);
            let answer = if url.contains("/manifest.json") {
                json!({ "id": "k", "name": "Torr", "resources": ["stream"], "types": ["movie", "series"], "idPrefixes": ["tt"] })
            } else if url.contains("/stream/movie/tt77.json") {
                json!({ "streams": [
                    { "name": "Magnet 1080p", "description": "👤 100 💾 4.0 GB", "infoHash": h.clone(), "fileIdx": 0,
                      "behaviorHints": { "filename": "Film.2020.1080p.mkv" } }
                ] })
            } else if url.contains("/api/v1/search") {
                json!([])
            } else if url.contains("/stream/stat") {
                json!({ "file_stats": [{ "id": 0, "path": "Film.2020.1080p.mkv", "length": 4_000_000_000u64 }] })
            } else if r.method().as_str() == "POST" && url == "/torrents"
                && serde_json::from_str::<Value>(&body).ok().is_some_and(|v| v["action"] == "list") {
                json!([{ "hash": h.clone(), "title": "Film.2020.1080p.mkv", "stat": 3, "loaded_size": 3_000_000_000u64,
                    "torrent_size": 4_000_000_000u64, "download_speed": 900_000.0, "active_peers": 2, "total_peers": 10,
                    "file_stats": [{ "id": 0, "path": "Film.2020.1080p.mkv", "length": 4_000_000_000u64, "bytes_completed": 2_000_000_000u64 }] }])
            } else {
                let _ = r.respond(tiny_http::Response::from_string("{}").with_status_code(404));
                continue;
            };
            let _ = r.respond(tiny_http::Response::from_string(answer.to_string()));
        });
        let dir = temp_dir("addon-fallback");
        let core = core_at(&dir, config(&base, &base));
        cinemeta(&dir, 77, "tt77");
        let manifest = format!("{base}/k/manifest.json");
        core.link.put_and_share("st", "stremioAddons", json!([{ "manifestUrl": manifest, "name": "Torr" }]), |_| {}).unwrap();
        let ix = Arc::new(catalogue::Made::new(vec![]).index());
        *core.api.index.write().unwrap() = Some(ix.clone());
        let titles = super::ext_titles::ExtTitles::at(&dir);
        let list = core.api.sources(&core, &ix, false, 77, None, true, true, SourcePolicy::default(), &super::debrid::Debrid::new(), &titles);
        assert!(list["sources"].as_array().unwrap().iter().any(|r| r["origin"] == "torrent"), "{list}");
        let addon_id = super::addons::short(&manifest);
        let key = format!("add|{addon_id}|movie:77|0.abc.def");
        let to = core.api.torrent_instead(&core, &key, "127.0.0.1").expect("the add-on's torrent plays through TorrServer");
        assert!(to.contains("/stream/"), "{to}");
        // Core remembers the add-on's key as playing that torrent, so Stream info finds its figures.
        assert!(core.api.opened_torrents.lock().unwrap().contains_key(&key));
        let q = HashMap::from([("k".to_string(), key)]);
        let (code, v) = core.api.handle(&core, &["torrent", "stats"], &q, None).unwrap();
        assert_eq!((code, v["found"].as_bool()), (200, Some(true)), "an add-on's key playing as a torrent is asked about: {v}");
        assert_eq!((v["name"].as_str(), v["speed"].as_f64()), (Some("Film.2020.1080p.mkv"), Some(900_000.0)));
        assert_eq!((v["peers"].as_u64(), v["have"].as_u64(), v["size"].as_u64()), (Some(2), Some(3_000_000_000), Some(4_000_000_000)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_direct_play_after_an_addon_fell_back_to_a_torrent_forgets_the_torrent() {
        let hash = "abcdef0123456789abcdef0123456789abcdef01";
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let (b, h) = (base.clone(), hash.to_string());
        std::thread::spawn(move || {
            for mut r in server.incoming_requests() {
                use std::io::Read;
                let url = r.url().to_string();
                let mut body = String::new();
                let _ = r.as_reader().read_to_string(&mut body);
                if url.starts_with("/direct.mkv") {
                    let response = tiny_http::Response::from_string("x").with_status_code(206)
                        .with_header(tiny_http::Header::from_bytes("Content-Range", "bytes 0-0/4000000000").unwrap())
                        .with_header(tiny_http::Header::from_bytes("Content-Type", "video/x-matroska").unwrap());
                    let _ = r.respond(response);
                    continue;
                }
                let answer = if url.contains("/manifest.json") {
                    json!({ "id": "k", "name": "Torr", "resources": ["stream"], "types": ["movie", "series"], "idPrefixes": ["tt"] })
                } else if url.contains("/stream/movie/tt77.json") {
                    json!({ "streams": [
                        { "name": "Direct 720p", "title": "Film.2020.720p.mkv", "url": format!("{b}/direct.mkv"), "behaviorHints": { "filename": "Film.2020.720p.mkv" } },
                        { "name": "Magnet 1080p", "description": "👤 100 💾 4.0 GB", "infoHash": h.clone(), "fileIdx": 0,
                          "behaviorHints": { "filename": "Film.2020.1080p.mkv" } }
                    ] })
                } else if url.contains("/api/v1/search") {
                    json!([])
                } else if url.contains("/stream/stat") {
                    json!({ "file_stats": [{ "id": 0, "path": "Film.mkv", "length": 4_000_000_000u64 }] })
                } else if r.method().as_str() == "POST" && url == "/torrents"
                    && serde_json::from_str::<Value>(&body).ok().is_some_and(|v| v["action"] == "list") {
                    json!([{ "hash": h.clone(), "title": "Film.2020.1080p.mkv", "stat": 3, "loaded_size": 3_000_000_000u64,
                        "torrent_size": 4_000_000_000u64, "download_speed": 900_000.0, "active_peers": 2, "total_peers": 10 }])
                } else {
                    let _ = r.respond(tiny_http::Response::from_string("{}").with_status_code(404));
                    continue;
                };
                let _ = r.respond(tiny_http::Response::from_string(answer.to_string()));
            }
        });
        let dir = temp_dir("direct-after-fallback");
        let ix = Arc::new(catalogue::Made::new(vec![]).index());
        cinemeta(&dir, 77, "tt77");
        let manifest = format!("{base}/k/manifest.json");
        let key = {
            let core = core_at(&dir, config(&base, &base));
            *core.api.index.write().unwrap() = Some(ix.clone());
            core.link.put_and_share("st", "stremioAddons", json!([{ "manifestUrl": manifest, "name": "Torr" }]), |_| {}).unwrap();
            let titles = super::ext_titles::ExtTitles::at(&dir);
            let list = core.api.sources(&core, &ix, false, 77, None, true, true, SourcePolicy::default(), &super::debrid::Debrid::new(), &titles);
            let key = list["sources"].as_array().unwrap().iter().find(|r| r["origin"] == "addon")
                .and_then(|r| r["key"].as_str()).expect("the direct stream has a row").to_string();
            let to = core.api.torrent_instead(&core, &key, "127.0.0.1").expect("the add-on's torrent plays through TorrServer");
            assert!(to.contains("/stream/"), "{to}");
            let q = HashMap::from([("k".to_string(), key.clone())]);
            let (_, v) = core.api.handle(&core, &["torrent", "stats"], &q, None).unwrap();
            assert_eq!(v["found"].as_bool(), Some(true), "the fallback is playing as a torrent: {v}");
            assert!(sources::opened_torrents(&core.api.dir).contains_key(&key));
            key
        };
        // A restart: the fallback is remembered; then the add-on's direct link works.
        let core = core_at(&dir, config(&base, &base));
        *core.api.index.write().unwrap() = Some(ix.clone());
        assert!(core.api.opened_torrents.lock().unwrap().contains_key(&key), "the fallback survived the restart");
        let (url, headers) = core.api.source(&core, &ix, &key).expect("the add-on plays directly now");
        assert_eq!(url, format!("{base}/direct.mkv"));
        assert!(headers.is_none());
        assert!(!core.api.opened_torrents.lock().unwrap().contains_key(&key), "a direct play drops the old torrent");
        assert!(sources::opened_torrents(&core.api.dir).get(&key).is_none(), "and the removal is kept for the next start");
        let q = HashMap::from([("k".to_string(), key.clone())]);
        let (code, v) = core.api.handle(&core, &["torrent", "stats"], &q, None).unwrap();
        assert_eq!((code, v["found"].as_bool()), (200, Some(false)), "a direct stream is not asked about as a torrent: {v}");
        drop(core);
        let core = core_at(&dir, config(&base, &base));
        let q = HashMap::from([("k".to_string(), key)]);
        let (_, v) = core.api.handle(&core, &["torrent", "stats"], &q, None).unwrap();
        assert_eq!(v["found"].as_bool(), Some(false), "the forgotten torrent stays forgotten after another restart: {v}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod multiview_route_tests {
    use super::*;
    use crate::multiview::{Accepted, Asked, Capacity, Claimed, Limit, Source, Why};

    fn query(max: Option<&str>) -> HashMap<String, String> {
        max.map(|v| HashMap::from([("max".to_string(), v.to_string())])).unwrap_or_default()
    }

    fn capacity(device_max: usize) -> Capacity {
        Capacity { panes: 2, device_max, limits: vec![Limit { name: "Playlist A".into(), allowed: 2, used: 1 }], note: Some("one free stream".into()) }
    }

    fn asked(id: &str) -> Asked {
        Asked { id: id.into(), key: format!("movie|p|{id}"), title: "Film".into(), detail: String::new(), live: false, kind: "film".into() }
    }

    #[test]
    fn a_capacity_read_clamps_the_cap_and_keeps_the_answers_shape() {
        for (asked_max, want) in [(None, 4), (Some("0"), 1), (Some("2"), 2), (Some("4"), 4), (Some("99"), 4), (Some("x"), 4)] {
            let calls = std::cell::Cell::new(0);
            let (code, v) = multiview_capacity(&query(asked_max), |max| {
                calls.set(calls.get() + 1);
                Capacity { device_max: max, ..capacity(max) }
            });
            assert_eq!((code, calls.get()), (200, 1), "one read, no second ask, for {asked_max:?}");
            assert_eq!((v["panes"].as_u64(), v["deviceMax"].as_u64()), (Some(2), Some(want as u64)), "{asked_max:?}");
            assert_eq!(v["limits"][0], json!({ "name": "Playlist A", "allowed": 2, "used": 1 }));
            assert_eq!(v["note"], "one free stream");
        }
        let (_, none_notes) = multiview_capacity(&query(None), |max| Capacity { note: None, ..capacity(max) });
        assert!(none_notes["note"].is_null(), "no note is null, not left out");
    }

    #[test]
    fn a_malformed_proposal_is_refused_before_anything_is_claimed() {
        let many = json!({ "session": "s1", "panes": (0..5).map(|i| json!({ "id": format!("p{i}"), "k": "movie|p|1" })).collect::<Vec<_>>() });
        let bad: Vec<Option<String>> = vec![
            None,
            Some(String::new()),
            Some("not json".into()),
            Some("{}".into()),
            Some(r#"{"session":"s1"}"#.into()),
            Some(r#"{"panes":[]}"#.into()),
            Some(r#"{"session":"","panes":[]}"#.into()),
            Some(r#"{"session":"s1","panes":{}}"#.into()),
            Some(r#"{"session":"s\n1","panes":[]}"#.into()),
            Some(many.to_string()),
        ];
        for body in bad {
            let refusals = std::cell::Cell::new(0);
            let (code, v) = multiview_claim(body.as_deref().map(str::as_bytes), |_, _, _| {
                refusals.set(refusals.get() + 1);
                panic!("nothing may be claimed from a malformed body");
            });
            assert_eq!((code, refusals.get()), (400, 0), "{body:?}");
            assert!(v["error"].as_str().is_some_and(|e| e.contains("session")), "{v}");
        }
        let seen = std::cell::RefCell::new((String::new(), 0usize, Vec::new()));
        let body = json!({ "session": "s1", "max": 12, "chosen": "p0", "panes": [{ "id": "p0", "k": "live|p|7", "title": "One", "detail": "S1", "live": true, "kind": "live" }] });
        let (code, _) = multiview_claim(Some(body.to_string().as_bytes()), |session, max, panes| {
            *seen.borrow_mut() = (session.to_string(), max, panes);
            Claimed { accepted: Vec::new(), rejected: Vec::new(), capacity: capacity(max), note: None }
        });
        assert_eq!(code, 200);
        let (session, max, panes) = seen.into_inner();
        assert_eq!((session.as_str(), max), ("s1", 4), "max is clamped to 1..4");
        assert_eq!(panes, vec![Asked { id: "p0".into(), key: "live|p|7".into(), title: "One".into(), detail: "S1".into(), live: true, kind: "live".into() }]);
        for (asked, want) in [(0, 1), (2, 2), (9, 4)] {
            let mut text = body.clone();
            text["max"] = json!(asked);
            let sent = std::cell::Cell::new(0);
            let (code, _) = multiview_claim(Some(text.to_string().as_bytes()), |_, max, _| {
                sent.set(max);
                Claimed { accepted: Vec::new(), rejected: Vec::new(), capacity: capacity(max), note: None }
            });
            assert_eq!((code, sent.get()), (200, want), "max {asked} clamps to {want}");
        }
    }

    #[test]
    fn a_claim_answer_lists_accept_and_reject_with_a_holder_beside_its_reason() {
        let holder = json!({ "device": "tv-1", "name": "Living room TV", "title": "Dune", "detail": "", "paused": false, "canStop": true, "who": {}, "mine": false, "art": null });
        let claimed = Claimed {
            accepted: vec![
                Accepted { id: "p0".into(), key: "live|p|7".into(), source: Source::Login },
                Accepted { id: "p2".into(), key: "live|free|nasa".into(), source: Source::Free },
            ],
            rejected: vec![
                ("p1".into(), Why::Limit),
                ("p3".into(), Why::Holder(holder.clone())),
                ("p4".into(), Why::Busy),
            ],
            capacity: Capacity { panes: 1, device_max: 4, limits: vec![Limit { name: "Playlist A".into(), allowed: 1, used: 1 }], note: Some("room".into()) },
            note: Some("one at a time".into()),
        };
        let body = json!({ "session": "s1", "max": 4, "panes": [asked("p0")] }).to_string();
        let (code, v) = multiview_claim(Some(body.as_bytes()), |_, _, _| claimed.clone());
        assert_eq!(code, 200);
        assert_eq!(v["accept"], json!([
            { "id": "p0", "k": "live|p|7", "source": "login" },
            { "id": "p2", "k": "live|free|nasa", "source": "free" },
        ]));
        assert_eq!(v["reject"], json!([
            { "id": "p1", "why": "limit", "holder": null },
            { "id": "p3", "why": "holder", "holder": holder },
            { "id": "p4", "why": "busy", "holder": null },
        ]), "why and holder sit side by side, the shape the app's Rejected reads");
        assert_eq!(v["limits"], json!([{ "name": "Playlist A", "allowed": 1, "used": 1 }]));
        assert_eq!((v["panes"].as_u64(), v["note"].as_str()), (Some(1), Some("one at a time")));
        // With no note on the claim, the capacity's note stands.
        let claimed = Claimed { note: None, ..claimed };
        assert_eq!(multiview_claimed(claimed)["note"], "room");
        assert!(multiview_claimed(Claimed { accepted: vec![], rejected: vec![], capacity: Capacity { note: None, ..capacity(4) }, note: None })["note"].is_null());
    }

    #[test]
    fn ending_a_session_needs_a_session_name_and_releases_just_that_one() {
        let released = std::cell::RefCell::new(Vec::<String>::new());
        let (code, v) = multiview_end(Some(br#"{"session":"s1"}"#.as_slice()), |s| released.borrow_mut().push(s.to_string()));
        assert_eq!((code, v["ok"].as_bool()), (200, Some(true)));
        assert_eq!(released.into_inner(), ["s1"]);
        let long = "s".repeat(81);
        let bad: Vec<Option<String>> = vec![
            None,
            Some(String::new()),
            Some("not json".into()),
            Some("{}".into()),
            Some(r#"{"session":""}"#.into()),
            Some(r#"{"session":1}"#.into()),
            Some(r#"{"session":"s\n1"}"#.into()),
            Some(json!({ "session": long }).to_string()),
        ];
        for body in bad {
            let called = std::cell::Cell::new(false);
            let got = multiview_end(body.as_deref().map(str::as_bytes), |_| called.set(true));
            assert_eq!((got.0, called.get()), (400, false), "{body:?}");
        }
    }
}

#[cfg(test)]
mod integration_pending_tests {
    use super::*;

    fn put_pending(profile: &str, code: &str) {
        SIMKL_PENDING.lock().unwrap().insert(profile.into(), PendingSimkl {
            device_code: code.into(),
            user_code: "TEST".into(),
            expires_at: i64::MAX,
        });
    }

    #[test]
    fn a_cancelled_simkl_sign_in_is_not_saved_when_its_poll_finishes() {
        put_pending("cancel-before", "d1");
        cancel_simkl_pending("cancel-before");
        let saved = std::sync::atomic::AtomicBool::new(false);
        let result = complete_simkl_sign_in("cancel-before", "d1", || {
            saved.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        assert!(result.is_err());
        assert!(!saved.load(std::sync::atomic::Ordering::SeqCst), "the save ran after the sign-in was cancelled");
        assert!(SIMKL_PENDING.lock().unwrap().get("cancel-before").is_none());
    }

    #[test]
    fn cancelling_a_simkl_sign_in_waits_for_a_save_in_progress() {
        put_pending("cancel-after", "d2");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let saver = std::thread::spawn(move || complete_simkl_sign_in("cancel-after", "d2", move || -> Result<(), String> {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            Ok(())
        }));
        entered_rx.recv_timeout(std::time::Duration::from_secs(3)).expect("save entered");
        let (cancel_tx, cancel_rx) = std::sync::mpsc::channel();
        let canceller = std::thread::spawn(move || {
            cancel_simkl_pending("cancel-after");
            let _ = cancel_tx.send(());
        });
        let early = cancel_rx.recv_timeout(std::time::Duration::from_millis(150));
        let _ = release_tx.send(());
        saver.join().unwrap().unwrap();
        canceller.join().unwrap();
        assert!(early.is_err(), "cancel overtook a save that was already running");
        assert!(SIMKL_PENDING.lock().unwrap().get("cancel-after").is_none());
    }
}

#[cfg(test)]
#[path = "api/plus_tests.rs"]
mod plus_tests;
