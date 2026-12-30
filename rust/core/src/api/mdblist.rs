//! MDBList's ratings and chosen lists, using the person's own API key.
//!
//! The key is an account setting (`mdblistKey`), masked in status. Lists shown on Home are an account setting too
//! (`mdblistRows`: `[{id,name,on}]`). Without a key nothing is fetched, cached or spawned. Ratings are kept 24 hours;
//! list items are kept until the key changes, a list is switched on afresh, or the key is removed. The key travels in
//! the query string, as MDBList requires, so it never appears in a URL we log, return or keep in a cache file.

use crate::Core;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const API: &str = "https://api.mdblist.com";
const KEY: &str = "mdblistKey";
const ROWS: &str = "mdblistRows";
const FILE: &str = "mdblist.json";
const BATCH: usize = 10;
const RATING_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const BODY_MOST: usize = 4 << 20;
const PAGE: usize = 100;
const PAGES_MOST: usize = 100;
const LIST_DEADLINE: Duration = Duration::from_secs(20);
/// A list MDBList says is gone is not asked for again for a while; other lists keep working.
const LIST_GONE_MS: i64 = 10 * 60 * 1000;
const BUSY: &str = "MDBList is busy; try later";
const BAD_KEY: &str = "MDBList didn't accept the key.";
const NO_ANSWER: &str = "MDBList didn't answer. Try again later.";
const BAD_ANSWER: &str = "MDBList didn't answer properly.";

#[derive(Clone, Serialize, Deserialize)]
struct Rating {
    #[serde(default)]
    at: i64,
    /// `null` remembers that MDBList had no rating for the id, so it isn't asked for again.
    #[serde(default)]
    value: Value,
}

#[derive(Clone, Serialize, Deserialize)]
struct ListMeta {
    id: i64,
    name: String,
    items: i64,
}

#[derive(Clone, Serialize, Deserialize)]
struct ShelfItem {
    show: bool,
    tmdb: i64,
    title: String,
    year: Option<i64>,
    poster: Option<String>,
    overview: Option<String>,
    score: Option<f64>,
    language: Option<String>,
    nsfw: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Cached {
    #[serde(default)]
    key: String,
    #[serde(default)]
    ratings: HashMap<String, Rating>,
    #[serde(default)]
    lists: Vec<ListMeta>,
    #[serde(default)]
    items: HashMap<i64, Vec<ShelfItem>>,
    /// Per list id: until when a 404 keeps that list from being asked for again, in local ms.
    #[serde(default)]
    list_until: HashMap<i64, i64>,
    /// Until when a 429's `Retry-After` (or a refused key) quietens requests, in local ms.
    #[serde(default)]
    until: i64,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Clone)]
struct Row {
    id: i64,
    name: String,
    on: bool,
}

struct Prep {
    path: PathBuf,
    state: Arc<Mutex<Cached>>,
    hash: String,
}

#[derive(Clone)]
struct Fail {
    message: String,
    until: i64,
    /// This failure belongs to one list (a 404), not to the whole key.
    list: bool,
}

impl Fail {
    fn new(message: &str, until: i64) -> Self {
        Fail { message: message.to_string(), until, list: false }
    }

    fn list(message: &str, until: i64) -> Self {
        Fail { message: message.to_string(), until, list: true }
    }
}

fn fail(message: &str) -> Fail {
    Fail::new(message, 0)
}

static CACHES: Mutex<Option<HashMap<PathBuf, Arc<Mutex<Cached>>>>> = Mutex::new(None);
/// Serialises reading and writing `mdblistRows` across the network write of its account record.
static ROWS_WRITE: Mutex<()> = Mutex::new(());

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn hash_key(key: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(key.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn cache_path(core: &Core) -> PathBuf {
    core.api.dir.join(FILE)
}

fn state_at(path: &Path) -> Arc<Mutex<Cached>> {
    let mut held = CACHES.lock().unwrap();
    let map = held.get_or_insert_with(HashMap::new);
    map.entry(path.to_path_buf())
        .or_insert_with(|| {
            let cached = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Cached>(&b).ok()).unwrap_or_default();
            Arc::new(Mutex::new(cached))
        })
        .clone()
}

fn save(path: &Path, cached: &Cached) {
    if let Ok(bytes) = serde_json::to_vec(cached) {
        let _ = crate::cache::atomic_write(path, &bytes);
    }
}

fn key_now(core: &Core) -> Option<String> {
    let key = core.link.synced(|s| s.settings.get(KEY).and_then(Value::as_str).unwrap_or("").trim().to_string());
    (!key.is_empty()).then_some(key)
}

fn rows_now(core: &Core) -> Vec<Row> {
    core.link.synced(|s| {
        s.settings
            .get(ROWS)
            .and_then(Value::as_array)
            .map(|all| {
                let mut seen = HashSet::new();
                all.iter()
                    .filter_map(|v| {
                        let id = v["id"].as_i64().filter(|id| *id > 0)?;
                        if !seen.insert(id) {
                            return None;
                        }
                        let name = clean_name(v["name"].as_str().unwrap_or(""));
                        let name = if name.is_empty() { format!("MDBList list {id}") } else { name };
                        Some(Row { id, name, on: v["on"].as_bool().unwrap_or(false) })
                    })
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn clean_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(120).collect::<String>().trim().to_string()
}

fn clear_at(path: &Path) {
    let state = state_at(path);
    let mut cached = state.lock().unwrap();
    *cached = Cached::default();
    let _ = std::fs::remove_file(path);
}

fn prep(core: &Core, key: &str) -> Prep {
    let path = cache_path(core);
    let hash = hash_key(key);
    let state = state_at(&path);
    {
        let mut cached = state.lock().unwrap();
        if cached.key != hash {
            let dirty = !cached.key.is_empty()
                || !cached.ratings.is_empty()
                || !cached.lists.is_empty()
                || !cached.items.is_empty()
                || cached.error.is_some()
                || cached.until != 0;
            *cached = Cached { key: hash.clone(), ..Default::default() };
            if dirty || path.exists() {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    Prep { path, state, hash }
}

fn blocked(cached: &Cached) -> Option<Fail> {
    (cached.until > now_ms()).then(|| Fail {
        message: cached.error.clone().unwrap_or_else(|| BUSY.to_string()),
        until: cached.until,
        list: false,
    })
}

fn last_fail(p: &Prep) -> Fail {
    let cached = p.state.lock().unwrap();
    match &cached.error {
        Some(message) => Fail { message: message.clone(), until: cached.until, list: false },
        None => Fail::new(NO_ANSWER, cached.until),
    }
}

fn note_fail(p: &Prep, f: &Fail) {
    let mut cached = p.state.lock().unwrap();
    if cached.key != p.hash {
        return;
    }
    cached.error = Some(f.message.clone());
    if !f.list && f.until > cached.until {
        cached.until = f.until;
    }
    save(&p.path, &cached);
}

fn note_list_fail(p: &Prep, f: &Fail, id: i64) {
    let mut cached = p.state.lock().unwrap();
    if cached.key != p.hash {
        return;
    }
    cached.error = Some(f.message.clone());
    if f.until > 0 {
        cached.list_until.insert(id, f.until);
    }
    save(&p.path, &cached);
}

fn note_ok(cached: &mut Cached) {
    cached.error = None;
    let now = now_ms();
    if cached.until <= now {
        cached.until = 0;
    }
    cached.list_until.retain(|_, until| *until > now);
}

fn fresh(at: i64, ttl: i64) -> bool {
    let now = now_ms();
    now >= at && now.saturating_sub(at) < ttl
}

#[cfg(test)]
thread_local! {
    static BASE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn api_base() -> String {
    #[cfg(test)]
    if let Some(base) = BASE.with(|b| b.borrow().clone()) {
        return base;
    }
    API.to_string()
}

fn agent() -> ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT
        .get_or_init(|| {
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(5))
                .timeout(Duration::from_secs(12))
                .user_agent("jaskTV")
                .build()
        })
        .clone()
}

struct Answer {
    body: Value,
    next: Option<String>,
    more: bool,
}

fn retry_ms(header: Option<&str>) -> i64 {
    // Header seconds, clamped so a bad value cannot reserve a cache for years; no overflow.
    let secs = header.and_then(|h| h.trim().parse::<u64>().ok()).unwrap_or(60).clamp(1, 7 * 24 * 3600);
    i64::try_from(secs.saturating_mul(1000)).unwrap_or(i64::MAX)
}

fn status_fail(code: u16, retry: Option<&str>) -> Fail {
    let now = now_ms();
    match code {
        429 => Fail::new(BUSY, now.saturating_add(retry_ms(retry))),
        401 | 403 => Fail::new(BAD_KEY, now.saturating_add(5 * 60 * 1000)),
        404 => Fail::list("MDBList didn't find that list.", now.saturating_add(LIST_GONE_MS)),
        _ => Fail::new(NO_ANSWER, 0),
    }
}

fn request(method: &str, path: &str, query: &str, body: Option<&Value>, key: &str) -> Result<Answer, Fail> {
    let mut url = format!("{}{}", api_base().trim_end_matches('/'), path);
    url.push('?');
    if !query.is_empty() {
        url.push_str(query);
        url.push('&');
    }
    url.push_str("apikey=");
    url.push_str(&crate::search::enc(key));
    let call = match method {
        "GET" => agent().get(&url).call(),
        "POST" => match body {
            Some(v) => agent().post(&url).set("Content-Type", "application/json").send_string(&v.to_string()),
            None => agent().post(&url).send_string(""),
        },
        _ => return Err(fail(BAD_ANSWER)),
    };
    let response = match call {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => return Err(status_fail(code, r.header("Retry-After"))),
        Err(_) => return Err(fail(NO_ANSWER)),
    };
    let status = response.status();
    if !(200..300).contains(&status) {
        return Err(status_fail(status, response.header("Retry-After")));
    }
    let next = response
        .header("X-Next-Cursor")
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null"))
        .map(str::to_string);
    let more = response.header("X-Has-More").is_some_and(|v| v.eq_ignore_ascii_case("true") || v.trim() == "1");
    let mut bytes = Vec::new();
    let mut reader = response.into_reader().take((BODY_MOST as u64) + 1);
    if reader.read_to_end(&mut bytes).is_err() {
        return Err(fail(NO_ANSWER));
    }
    if bytes.len() > BODY_MOST {
        return Err(fail(BAD_ANSWER));
    }
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| fail(BAD_ANSWER))?;
    Ok(Answer { body, next, more })
}

fn number(v: &Value) -> Option<f64> {
    let n = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Object(o) => ["value", "rating", "score", "provider_rating", "average"].iter().find_map(|k| o.get(*k).and_then(number)),
        _ => None,
    }?;
    (n.is_finite() && n >= 0.0).then_some(n)
}

fn source_key(s: &str) -> Option<&'static str> {
    match s.trim().to_ascii_lowercase().as_str() {
        "score" | "score_average" | "average" | "mdblist" => Some("score"),
        "imdb" => Some("imdb"),
        "tomatoes" | "rt" | "rottentomatoes" | "rotten_tomatoes" => Some("tomatoes"),
        "metacritic" => Some("metacritic"),
        "trakt" => Some("trakt"),
        "tmdb" => Some("tmdb"),
        "letterboxd" => Some("letterboxd"),
        "audience" => Some("audience"),
        "mal" => Some("mal"),
        "rogerebert" => Some("rogerebert"),
        _ => None,
    }
}

fn rating_values(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(n) = number(&v["provider_rating"]) {
        out.insert("score".into(), json!(n));
    }
    if let Some(obj) = v.as_object() {
        for (key, value) in obj {
            if let Some(name) = source_key(key) {
                if let Some(n) = number(value) {
                    out.entry(name.to_string()).or_insert(json!(n));
                }
            }
        }
    }
    match &v["ratings"] {
        Value::Array(all) => {
            for r in all {
                if let Some(src) = r["source"].as_str().or(r["name"].as_str()).or(r["provider"].as_str()) {
                    if let Some(name) = source_key(src) {
                        let n = number(&r["value"]).or_else(|| number(&r["rating"])).or_else(|| number(r));
                        if let Some(n) = n {
                            out.entry(name.to_string()).or_insert(json!(n));
                        }
                    }
                } else if let Some(map) = r.as_object() {
                    for (key, value) in map {
                        if let Some(name) = source_key(key) {
                            if let Some(n) = number(value) {
                                out.entry(name.to_string()).or_insert(json!(n));
                            }
                        }
                    }
                }
            }
        }
        Value::Object(map) => {
            for (key, value) in map {
                if let Some(name) = source_key(key) {
                    if let Some(n) = number(value) {
                        out.entry(name.to_string()).or_insert(json!(n));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn result_id(v: &Value) -> Option<i64> {
    v["provider_id"]
        .as_str()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .or_else(|| v["provider_id"].as_i64())
        .or_else(|| v["ids"]["tmdb"].as_i64())
        .or_else(|| v["tmdb"].as_i64())
        .or_else(|| v["id"].as_i64())
        .filter(|id| *id > 0)
}

fn ratings_map(body: &Value, asked: &[i64]) -> Result<HashMap<i64, Value>, Fail> {
    let mut out = HashMap::new();
    match body {
        Value::Array(items) => {
            if items.iter().any(|v| !v.is_object()) {
                return Err(fail(BAD_ANSWER));
            }
            for v in items {
                if let Some(id) = result_id(v) {
                    let values = rating_values(v);
                    if !values.is_empty() {
                        out.insert(id, Value::Object(values));
                    }
                } else if let Some(map) = v.as_object() {
                    for (key, value) in map {
                        if let Ok(id) = key.trim().parse::<i64>() {
                            if id > 0 {
                                let values = if value.is_object() { rating_values(value) } else {
                                    let mut one = Map::new();
                                    if let Some(n) = number(value) {
                                        one.insert("score".into(), json!(n));
                                    }
                                    one
                                };
                                if !values.is_empty() {
                                    out.insert(id, Value::Object(values));
                                }
                            }
                        }
                    }
                }
            }
        }
        Value::Object(map) => {
            if let Some(Value::Array(all)) = map.get("ratings") {
                if all.iter().any(|v| v.get("provider_id").is_some() || v.get("provider_rating").is_some() || v.get("ids").is_some() || v.get("tmdb").is_some()) {
                    return ratings_map(&Value::Array(all.clone()), asked);
                }
            }
            let one = map.contains_key("provider_rating") || map.contains_key("ratings") || map.contains_key("provider_id");
            if one {
                let values = rating_values(body);
                if !values.is_empty() {
                    if let Some(id) = result_id(body) {
                        out.insert(id, Value::Object(values));
                    } else if asked.len() == 1 {
                        out.insert(asked[0], Value::Object(values));
                    } else {
                        return Err(fail(BAD_ANSWER));
                    }
                }
            } else if !map.is_empty() {
                let mut numeric = false;
                for (key, value) in map {
                    if let Ok(id) = key.trim().parse::<i64>() {
                        numeric = true;
                        if id > 0 {
                            let values = if value.is_object() { rating_values(value) } else {
                                let mut one = Map::new();
                                if let Some(n) = number(value) {
                                    one.insert("score".into(), json!(n));
                                }
                                one
                            };
                            if !values.is_empty() {
                                out.insert(id, Value::Object(values));
                            }
                        }
                    }
                }
                if !numeric {
                    return Err(fail(BAD_ANSWER));
                }
            }
        }
        _ => return Err(fail(BAD_ANSWER)),
    }
    Ok(out)
}

fn parse_lists(body: &Value) -> Result<Vec<ListMeta>, Fail> {
    let Some(all) = body.as_array() else { return Err(fail(BAD_ANSWER)) };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for v in all {
        let Some(id) = v["id"].as_i64().filter(|id| *id > 0) else { continue };
        let name = clean_name(v["name"].as_str().unwrap_or(""));
        if name.is_empty() || !seen.insert(id) {
            continue;
        }
        let items = v["items"].as_i64().unwrap_or(0).max(0);
        out.push(ListMeta { id, name, items });
    }
    if !all.is_empty() && out.is_empty() {
        return Err(fail(BAD_ANSWER));
    }
    Ok(out)
}

fn rating_flights() -> &'static crate::flight::Flights<HashMap<i64, Value>> {
    static F: OnceLock<crate::flight::Flights<HashMap<i64, Value>>> = OnceLock::new();
    F.get_or_init(crate::flight::Flights::new)
}

fn lists_flights() -> &'static crate::flight::Flights<Vec<ListMeta>> {
    static F: OnceLock<crate::flight::Flights<Vec<ListMeta>>> = OnceLock::new();
    F.get_or_init(crate::flight::Flights::new)
}

fn items_flights() -> &'static crate::flight::Flights<Vec<ShelfItem>> {
    static F: OnceLock<crate::flight::Flights<Vec<ShelfItem>>> = OnceLock::new();
    F.get_or_init(crate::flight::Flights::new)
}

fn lists_for(p: &Prep, key: &str, force: bool) -> Result<Vec<ListMeta>, Fail> {
    {
        let cached = p.state.lock().unwrap();
        if cached.key != p.hash {
            return Err(fail(BAD_ANSWER));
        }
        if !force && !cached.lists.is_empty() {
            return Ok(cached.lists.clone());
        }
        if let Some(f) = blocked(&cached) {
            return Err(f);
        }
    }
    let flight = PathBuf::from(format!("{}|lists|{}|{}", p.path.display(), p.hash, if force { 1 } else { 0 }));
    let key = key.to_string();
    let got = lists_flights().get(flight, || {
        {
            let cached = p.state.lock().unwrap();
            if cached.key != p.hash {
                return None;
            }
            if !force && !cached.lists.is_empty() {
                return Some(cached.lists.clone());
            }
            if blocked(&cached).is_some() {
                return None;
            }
        }
        match request("GET", "/lists/user", "", None, &key) {
            Ok(answer) => match parse_lists(&answer.body) {
                Ok(lists) => {
                    let mut cached = p.state.lock().unwrap();
                    if cached.key != p.hash {
                        return None;
                    }
                    cached.lists = lists.clone();
                    note_ok(&mut cached);
                    save(&p.path, &cached);
                    Some(lists)
                }
                Err(f) => {
                    note_fail(p, &f);
                    None
                }
            },
            Err(f) => {
                note_fail(p, &f);
                None
            }
        }
    });
    match got {
        Some(lists) => Ok(lists),
        None => Err(last_fail(p)),
    }
}

fn cached_lists(p: &Prep) -> Option<Vec<ListMeta>> {
    let cached = p.state.lock().unwrap();
    (cached.key == p.hash && !cached.lists.is_empty()).then(|| cached.lists.clone())
}

/// The ratings of up to any number of TMDB ids, split into MDBList's batches of ten. Returned by TMDB id.
pub(super) fn ratings_many(core: &Core, show: bool, ids: &[i64]) -> HashMap<i64, Value> {
    let mut out = HashMap::new();
    let Some(key) = key_now(core) else {
        clear_at(&cache_path(core));
        return out;
    };
    let mut wanted = Vec::new();
    let mut seen = HashSet::new();
    for &id in ids {
        if id > 0 && seen.insert(id) {
            wanted.push(id);
        }
    }
    if wanted.is_empty() {
        return out;
    }
    let p = prep(core, &key);
    let kind = if show { "show" } else { "movie" };
    let mut missing = Vec::new();
    {
        let cached = p.state.lock().unwrap();
        if cached.key != p.hash {
            return out;
        }
        for &id in &wanted {
            let name = format!("{kind}:{id}");
            if let Some(r) = cached.ratings.get(&name).filter(|r| fresh(r.at, RATING_TTL_MS)) {
                if !r.value.is_null() {
                    out.insert(id, r.value.clone());
                }
            } else {
                missing.push(id);
            }
        }
    }
    if missing.is_empty() {
        return out;
    }
    for chunk in missing.chunks(BATCH) {
        {
            let cached = p.state.lock().unwrap();
            if cached.key != p.hash || blocked(&cached).is_some() {
                break;
            }
        }
        let ids = chunk.to_vec();
        let flight = PathBuf::from(format!(
            "{}|rating|{}|{}|{}",
            p.path.display(),
            p.hash,
            kind,
            ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(",")
        ));
        let key = key.clone();
        let got = rating_flights().get(flight, || {
            let mut need = Vec::new();
            let mut got = HashMap::new();
            {
                let cached = p.state.lock().unwrap();
                if cached.key != p.hash || blocked(&cached).is_some() {
                    return None;
                }
                for &id in &ids {
                    let name = format!("{kind}:{id}");
                    if let Some(r) = cached.ratings.get(&name).filter(|r| fresh(r.at, RATING_TTL_MS)) {
                        if !r.value.is_null() {
                            got.insert(id, r.value.clone());
                        }
                    } else {
                        need.push(id);
                    }
                }
            }
            if !need.is_empty() {
                let body = json!({ "provider": "tmdb", "ids": need });
                let answer = match request("POST", &format!("/rating/{kind}/score_average"), "", Some(&body), &key) {
                    Ok(a) => a,
                    Err(f) => {
                        note_fail(&p, &f);
                        return None;
                    }
                };
                let found = match ratings_map(&answer.body, &need) {
                    Ok(found) => found,
                    Err(f) => {
                        note_fail(&p, &f);
                        return None;
                    }
                };
                let mut cached = p.state.lock().unwrap();
                if cached.key != p.hash {
                    return None;
                }
                let at = now_ms();
                cached.ratings.retain(|_, r| fresh(r.at, RATING_TTL_MS));
                for &id in &need {
                    let value = found.get(&id).cloned().unwrap_or(Value::Null);
                    cached.ratings.insert(format!("{kind}:{id}"), Rating { at, value });
                    if let Some(value) = found.get(&id) {
                        got.insert(id, value.clone());
                    }
                }
                note_ok(&mut cached);
                save(&p.path, &cached);
            }
            Some(got)
        });
        match got {
            Some(found) => {
                for id in chunk {
                    if let Some(value) = found.get(id) {
                        out.insert(*id, value.clone());
                    }
                }
            }
            None => break,
        }
    }
    out
}

/// One title's MDBList ratings (`score`, `imdb`, `tomatoes`, `metacritic`, …), or None without a key or an answer.
pub(super) fn ratings(core: &Core, show: bool, tmdb: i64) -> Option<Value> {
    if tmdb <= 0 {
        return None;
    }
    ratings_many(core, show, &[tmdb]).remove(&tmdb)
}

fn parse_item(v: &Value, show: bool) -> Option<ShelfItem> {
    let tmdb = v["ids"]["tmdb"].as_i64().or_else(|| v["tmdb"].as_i64()).or_else(|| v["id"].as_i64()).filter(|id| *id > 0)?;
    let title = v["title"].as_str().or(v["name"].as_str()).map(clean_name).filter(|t| !t.is_empty())?;
    let year = v["release_year"]
        .as_i64()
        .or_else(|| v["year"].as_i64())
        .or_else(|| {
            v["release_date"]
                .as_str()
                .or(v["first_air_date"].as_str())
                .and_then(|d| d.get(..4))
                .and_then(|y| y.parse::<i64>().ok())
        })
        .filter(|y| (1800..=2200).contains(y));
    let poster = v["poster"]
        .as_str()
        .filter(|s| s.starts_with("https://image.tmdb.org/") && s.len() <= 500)
        .map(str::to_string)
        .or_else(|| {
            v["poster_path"]
                .as_str()
                .filter(|p| p.starts_with('/'))
                .and_then(|p| super::img(Some(p), "w342"))
        });
    let overview = v["overview"].as_str().or(v["description"].as_str()).map(|s| s.chars().take(2000).collect::<String>());
    let score = number(&v["score"]).or_else(|| number(&v["ratings"]["score"]));
    let language = v["language"].as_str().filter(|s| !s.is_empty() && s.len() <= 16).map(str::to_string);
    let nsfw = v["adult"].as_bool().unwrap_or_else(|| v["adult"].as_i64().is_some_and(|n| n != 0));
    Some(ShelfItem { show, tmdb, title, year, poster, overview, score, language, nsfw })
}

fn fetch_items(key: &str, id: i64) -> Result<Vec<ShelfItem>, Fail> {
    let started = Instant::now();
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut raw_count = 0usize;
    let mut cursor: Option<String> = None;
    let mut offset = 0usize;
    let mut seen_cursors = HashSet::new();
    let mut pages = 0usize;
    loop {
        if pages >= PAGES_MOST || started.elapsed() > LIST_DEADLINE {
            return Err(fail(BAD_ANSWER));
        }
        let mut query = format!("limit={PAGE}");
        if let Some(c) = &cursor {
            query.push_str("&cursor=");
            query.push_str(&crate::search::enc(c));
        } else if offset > 0 {
            query.push_str(&format!("&offset={offset}"));
        }
        let answer = request("GET", &format!("/lists/{id}/items"), &query, None, key)?;
        let Some(obj) = answer.body.as_object() else { return Err(fail(BAD_ANSWER)) };
        if !obj.contains_key("movies") && !obj.contains_key("shows") {
            return Err(fail(BAD_ANSWER));
        }
        let mut page_items = 0usize;
        for (name, show) in [("movies", false), ("shows", true)] {
            match obj.get(name) {
                None | Some(Value::Null) => {}
                Some(Value::Array(all)) => {
                    for v in all {
                        page_items += 1;
                        raw_count += 1;
                        if let Some(item) = parse_item(v, show) {
                            if seen_ids.insert((item.show, item.tmdb)) {
                                out.push(item);
                            }
                        }
                    }
                }
                Some(_) => return Err(fail(BAD_ANSWER)),
            }
        }
        let next = answer
            .next
            .clone()
            .or_else(|| answer.body["pagination"]["next_cursor"].as_str().map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null")).map(str::to_string));
        if let Some(next) = next {
            if !seen_cursors.insert(next.clone()) {
                return Err(fail(BAD_ANSWER));
            }
            cursor = Some(next);
            offset = 0;
            pages += 1;
            continue;
        }
        if answer.more {
            if page_items == 0 {
                return Err(fail(BAD_ANSWER));
            }
            cursor = None;
            offset = offset.saturating_add(page_items);
            pages += 1;
            continue;
        }
        break;
    }
    if raw_count > 0 && out.is_empty() {
        return Err(fail(BAD_ANSWER));
    }
    Ok(out)
}

fn items_for(p: &Prep, key: &str, id: i64) -> Result<Vec<ShelfItem>, Fail> {
    {
        let cached = p.state.lock().unwrap();
        if cached.key != p.hash {
            return Err(fail(BAD_ANSWER));
        }
        if let Some(items) = cached.items.get(&id) {
            return Ok(items.clone());
        }
        if let Some(f) = blocked(&cached) {
            return Err(f);
        }
        if let Some(until) = cached.list_until.get(&id).copied().filter(|until| *until > now_ms()) {
            return Err(Fail::list(cached.error.as_deref().unwrap_or("MDBList didn't find that list."), until));
        }
    }
    let flight = PathBuf::from(format!("{}|items|{}|{}", p.path.display(), p.hash, id));
    let key = key.to_string();
    let got = items_flights().get(flight, || {
        {
            let cached = p.state.lock().unwrap();
            if cached.key != p.hash {
                return None;
            }
            if let Some(items) = cached.items.get(&id) {
                return Some(items.clone());
            }
            if blocked(&cached).is_some() {
                return None;
            }
            if cached.list_until.get(&id).is_some_and(|until| *until > now_ms()) {
                return None;
            }
        }
        match fetch_items(&key, id) {
            Ok(items) => {
                let mut cached = p.state.lock().unwrap();
                if cached.key != p.hash {
                    return None;
                }
                cached.items.insert(id, items.clone());
                cached.list_until.remove(&id);
                note_ok(&mut cached);
                save(&p.path, &cached);
                Some(items)
            }
            Err(f) => {
                if f.list {
                    note_list_fail(p, &f, id);
                } else {
                    note_fail(p, &f);
                }
                None
            }
        }
    });
    match got {
        Some(items) => Ok(items),
        None => Err(last_fail(p)),
    }
}

/// The shelves of the lists switched on, for films or shows. Each is `mdblist-<id>` with the list's name.
pub(super) fn shelves(core: &Core, shows: bool) -> Vec<Value> {
    let Some(key) = key_now(core) else {
        clear_at(&cache_path(core));
        return Vec::new();
    };
    let rows: Vec<Row> = rows_now(core).into_iter().filter(|r| r.on).collect();
    if rows.is_empty() {
        return Vec::new();
    }
    let p = prep(core, &key);
    let owned = super::owned_snapshot(core);
    let mut shelves = crate::discovery::Shelves::default();
    for row in rows {
        let items = match items_for(&p, &key, row.id) {
            Ok(items) => items,
            Err(_) => continue,
        };
        let mut cards = Vec::new();
        for item in items.into_iter().filter(|item| item.show == shows) {
            let tmdb = item.tmdb;
            let mine = owned
                .iter()
                .any(|o| o.show == shows && (o.tmdb == Some(tmdb) || o.own_key == super::own_key(&item.title, item.year)));
            let d = json!({
                "title": item.title,
                "poster": item.poster,
                "backdrop": Value::Null,
                "year": item.year,
                "tmdbScore": item.score,
                "overview": item.overview,
                "genres": [],
                "originalLanguage": item.language,
                "nsfw": item.nsfw,
            });
            let mut card = super::title_card(None, Some(&d), shows, tmdb);
            card["quality"] = json!(0);
            card["owned"] = json!(mine);
            cards.push(card);
        }
        let title = {
            let cached = p.state.lock().unwrap();
            cached
                .lists
                .iter()
                .find(|l| l.id == row.id)
                .map(|l| l.name.clone())
                .unwrap_or(row.name)
        };
        shelves.add(&format!("mdblist-{}", row.id), &title, "posters", 1, cards);
    }
    shelves.done()
}

/// Switches one of the person's lists on or off (`{"id": 123, "on": true}`), keeping its name.
pub(super) fn set_row(core: &Core, v: &Value) -> Result<(), String> {
    let id = v["id"].as_i64().filter(|id| *id > 0).ok_or("expected {id, on}")?;
    let on = v["on"].as_bool().ok_or("expected {id, on}")?;
    let Some(key) = key_now(core) else {
        clear_at(&cache_path(core));
        return Err("Add an MDBList key first.".into());
    };
    let p = prep(core, &key);
    let before = rows_now(core);
    let existing = before.iter().find(|r| r.id == id).cloned();
    let name = match existing.as_ref() {
        Some(row) => row.name.clone(),
        None => {
            let lists = match cached_lists(&p) {
                Some(lists) => lists,
                None => lists_for(&p, &key, true).map_err(|e| e.message)?,
            };
            lists
                .into_iter()
                .find(|l| l.id == id)
                .map(|l| l.name)
                .ok_or("That list isn't in your MDBList account.")?
        }
    };
    // Read the rows again after any wait so a change another device made meanwhile is kept.
    // The lock stays through put_record, which only applies the new rows after the account answers:
    // two switches at once must not each read the old rows and write one of them away.
    let _writing = ROWS_WRITE.lock().unwrap();
    let mut rows = rows_now(core);
    if let Some(row) = rows.iter_mut().find(|r| r.id == id) {
        row.name = name;
        row.on = on;
    } else {
        rows.push(Row { id, name, on });
    }
    let value: Vec<Value> = rows.iter().map(|r| json!({ "id": r.id, "name": r.name, "on": r.on })).collect();
    core.link.put_record("st", ROWS, Value::Array(value))?;
    if on && existing.as_ref().is_none_or(|r| !r.on) {
        let mut cached = p.state.lock().unwrap();
        if cached.key == p.hash && cached.items.remove(&id).is_some() {
            save(&p.path, &cached);
        }
    }
    Ok(())
}

/// `GET /api/mdblist`: the key masked, the person's lists with their switches, the shelves they make, and any note.
pub(super) fn status(core: &Core) -> Value {
    let Some(key) = key_now(core) else {
        clear_at(&cache_path(core));
        return json!({ "key": { "set": false, "last4": "" }, "lists": [], "rows": [], "error": null });
    };
    let last4: String = key.chars().rev().take(4).collect::<String>().chars().rev().collect();
    let p = prep(core, &key);
    let fetched = lists_for(&p, &key, true);
    let rows = rows_now(core);
    let lists = match &fetched {
        Ok(lists) => lists.clone(),
        Err(_) => {
            let cached = p.state.lock().unwrap();
            cached.lists.clone()
        }
    };
    let on: HashMap<i64, bool> = rows.iter().map(|r| (r.id, r.on)).collect();
    let mut shown = Vec::new();
    let mut seen = HashSet::new();
    for l in lists {
        if seen.insert(l.id) {
            shown.push(json!({ "id": l.id, "name": l.name, "items": l.items, "on": on.get(&l.id).copied().unwrap_or(false) }));
        }
    }
    for r in &rows {
        if seen.insert(r.id) {
            shown.push(json!({ "id": r.id, "name": r.name, "items": 0, "on": r.on }));
        }
    }
    let shelves = shelves(core, false);
    let error = p.state.lock().unwrap().error.clone();
    json!({ "key": { "set": true, "last4": last4 }, "lists": shown, "rows": shelves, "error": error })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Core};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;

    #[derive(Clone)]
    struct Seen {
        method: String,
        url: String,
        body: String,
    }

    fn head(name: &str, value: &str) -> tiny_http::Header {
        tiny_http::Header::from_bytes(name, value).unwrap()
    }

    fn fake(
        mut handle: impl FnMut(&str, &str, &str) -> (u16, Value, Vec<(String, String)>) + Send + 'static,
    ) -> (String, Arc<StdMutex<Vec<Seen>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let method = request.method().as_str().to_string();
                let url = request.url().to_string();
                let mut body = String::new();
                let _ = request.as_reader().read_to_string(&mut body);
                log.lock().unwrap().push(Seen { method: method.clone(), url: url.clone(), body: body.clone() });
                let (status, value, headers) = handle(&method, &url, &body);
                let mut reply = tiny_http::Response::from_string(value.to_string())
                    .with_status_code(status)
                    .with_header(head("Content-Type", "application/json"));
                for (name, value) in headers {
                    reply = reply.with_header(head(&name, &value));
                }
                let _ = request.respond(reply);
            }
        });
        (base, seen)
    }

    struct Base;
    impl Base {
        fn set(base: &str) -> Self {
            BASE.with(|b| *b.borrow_mut() = Some(base.to_string()));
            Base
        }
    }
    impl Drop for Base {
        fn drop(&mut self) {
            BASE.with(|b| *b.borrow_mut() = None);
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jasktv-mdblist-{name}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A core on a fresh temp directory, with one owned film (TMDB 42) so shelf cards can be checked.
    fn core_named(name: &str) -> (Arc<Core>, PathBuf) {
        let dir = temp_dir(name);
        let link = crate::link::Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        core_at(dir, link)
    }

    fn core_signed(name: &str, account: &str) -> (Arc<Core>, PathBuf) {
        let dir = temp_dir(name);
        let saved = json!({
            "access_secret": "access-secret-for-tests",
            "server": account,
            "token": "jt1.test.token",
            "device_id": "device-1",
            "email": "tv@example.invalid",
            "account_key": jasktv_engine::crypto::key_to_text(&[7u8; 32]),
            "record_rev": 0,
            "tag": "tagtag12"
        });
        std::fs::write(dir.join("state.json"), saved.to_string()).unwrap();
        let link = crate::link::Link::load(dir.join("state.json"), account, 7000, "full", vec![]);
        core_at(dir, link)
    }

    fn core_at(dir: PathBuf, link: Arc<crate::link::Link>) -> (Arc<Core>, PathBuf) {
        let media_dir = dir.join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(
            media_dir.join("media.json"),
            json!({
                "folders": [],
                "files": [{
                    "id": "owned-1", "path": "/tmp/Owned Film.mkv", "kind": "movie",
                    "guess_title": "Owned Film", "tmdb": 42, "title": "Owned Film", "year": 2020
                }],
                "scanned": 0
            })
            .to_string(),
        )
        .unwrap();
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("matcher.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("shared"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let search = crate::search::Search::new(Config::default(), services.clone());
        let core = Arc::new(Core {
            account_panel: String::new(),
            listen: String::new(),
            tickets: Default::default(),
            hosts: Vec::new(),
            shared,
            guides,
            status_now: Default::default(),
            search,
            link,
            provider,
            matcher,
            services,
            lan,
            tv: Default::default(),
            images: Arc::new(crate::images::Images::new(dir.join("images"), 1 << 20)),
            meta: Arc::new(crate::meta::Meta::new(dir.join("meta"))),
            anime: crate::anime::Anime::nobody(&dir.join("anime")),
            library: None,
            media: Some(Arc::new(crate::media::Media::new(&media_dir))),
            api: crate::api::Api::new(dir.join("api")),
        });
        (core, dir)
    }

    fn set_key(core: &Core, key: &str) {
        core.link.put_record("st", KEY, json!(key)).unwrap();
    }

    fn clear_key(core: &Core) {
        core.link.remove_and_share("st", KEY, |_| {}).unwrap();
    }

    /// An account server for three writes (the key and two list switches); the second write is held
    /// for `delay` after telling the test it arrived, so a second switch overlaps the first.
    fn account_server(delay: Duration) -> (String, std::sync::mpsc::Receiver<()>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tell, arrived) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for seq in 1..=3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let sent: Value = serde_json::from_slice(&body).unwrap();
                if seq == 2 {
                    let _ = tell.send(());
                    std::thread::sleep(delay);
                }
                let accepted: Vec<Value> = sent["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| json!({ "id": r["id"], "seq": seq }))
                    .collect();
                let reply = json!({ "seq": seq, "accepted": accepted, "stale": [], "now": now_ms() }).to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
        });
        (url, arrived)
    }

    #[test]
    fn no_key_makes_no_request_and_no_shelves() {
        let (base, seen) = fake(|_, _, _| (200, json!([]), vec![]));
        let _base = Base::set(&base);
        let (core, dir) = core_named("nokey");
        assert_eq!(shelves(&core, false), Vec::<Value>::new());
        assert_eq!(shelves(&core, true), Vec::<Value>::new());
        assert!(ratings(&core, false, 42).is_none());
        let st = status(&core);
        assert_eq!(st["key"], json!({ "set": false, "last4": "" }));
        assert_eq!(st["lists"], json!([]));
        assert_eq!(st["rows"], json!([]));
        assert!(seen.lock().unwrap().is_empty(), "nothing was asked of MDBList");
        assert!(!cache_path(&core).exists(), "and nothing was cached");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_saved_key_is_shown_masked() {
        let (base, seen) = fake(|method, url, _| {
            if method == "GET" && url.starts_with("/lists/user?") {
                (200, json!([{ "id": 7, "name": "Favourites", "items": 2 }]), vec![])
            } else {
                (404, json!({ "error": "unexpected" }), vec![])
            }
        });
        let _base = Base::set(&base);
        let (core, dir) = core_named("masked");
        set_key(&core, "test-key-9876543210");
        let st = status(&core);
        assert_eq!(st["key"], json!({ "set": true, "last4": "3210" }));
        let text = st.to_string();
        assert!(!text.contains("9876543210") && !text.contains("test-key"), "the key itself never leaves core");
        assert_eq!(st["lists"][0], json!({ "id": 7, "name": "Favourites", "items": 2, "on": false }));
        let asked = seen.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].url.starts_with("/lists/user?apikey=test-key-9876543210"));
        let cached = std::fs::read_to_string(cache_path(&core)).unwrap();
        assert!(!cached.contains("test-key-9876543210"), "cache file keeps only a hash of the key");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ratings_are_asked_for_in_batches_of_ten() {
        let (base, seen) = fake(|method, url, body| {
            assert_eq!(method, "POST");
            assert!(url.starts_with("/rating/movie/score_average?apikey="));
            let v: Value = serde_json::from_str(body).unwrap();
            assert_eq!(v["provider"], "tmdb");
            let ids = v["ids"].as_array().unwrap();
            let answer: Vec<Value> = ids
                .iter()
                .map(|id| json!({ "provider_id": id.to_string(), "provider_rating": 7.5, "ratings": [{ "source": "imdb", "value": 8.0 }] }))
                .collect();
            (200, Value::Array(answer), vec![])
        });
        let _base = Base::set(&base);
        let (core, dir) = core_named("batches");
        set_key(&core, "batch-key-1234");
        let ids: Vec<i64> = (1..=23).collect();
        let got = ratings_many(&core, false, &ids);
        assert_eq!(got.len(), 23);
        assert_eq!(got[&23], json!({ "score": 7.5, "imdb": 8.0 }));
        let asked = seen.lock().unwrap();
        assert_eq!(asked.len(), 3, "23 ids are 10, 10 and 3");
        let sizes: Vec<usize> = asked
            .iter()
            .map(|s| serde_json::from_str::<Value>(&s.body).unwrap()["ids"].as_array().unwrap().len())
            .collect();
        assert_eq!(sizes, [10, 10, 3]);
        drop(asked);
        assert_eq!(ratings(&core, false, 23), Some(json!({ "score": 7.5, "imdb": 8.0 })));
        assert_eq!(seen.lock().unwrap().len(), 3, "the second ask is cached");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_429_stops_and_says_mdb_list_is_busy() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let (base, seen) = fake(move |method, url, _| {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            if method == "POST" && url.starts_with("/rating/movie/score_average") && n == 0 {
                (429, json!({ "error": "API rate limit exceeded!" }), vec![("Retry-After".into(), "120".into())])
            } else {
                (200, json!([]), vec![])
            }
        });
        let _base = Base::set(&base);
        let (core, dir) = core_named("busy");
        set_key(&core, "busy-key-5678");
        let ids: Vec<i64> = (1..=25).collect();
        assert!(ratings_many(&core, false, &ids).is_empty());
        assert_eq!(seen.lock().unwrap().len(), 1, "the remaining batches are not sent");
        let st = status(&core);
        assert_eq!(st["error"], json!(BUSY));
        assert_eq!(seen.lock().unwrap().len(), 1, "Retry-After is honoured, including by status");
        assert!(ratings(&core, false, 7).is_none());
        assert_eq!(seen.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chosen_list_items_become_shelf_cards_with_owned_set() {
        let (base, seen) = fake(|method, url, _| {
            if method == "GET" && url.starts_with("/lists/user?") {
                return (200, json!([{ "id": 7, "name": "My Picks", "items": 3 }]), vec![]);
            }
            if method == "GET" && url.contains("/lists/7/items") {
                if url.contains("cursor=c2") {
                    return (
                        200,
                        json!({ "movies": [], "shows": [{ "id": 99, "title": "A Show", "release_year": 2019, "language": "en" }], "pagination": {} }),
                        vec![],
                    );
                }
                return (
                    200,
                    json!({
                        "movies": [
                            { "id": 42, "title": "Owned Film", "release_year": 2020, "adult": 0, "ids": { "tmdb": 42 } },
                            { "id": 43, "title": "Other Film", "release_year": 2021, "adult": 0, "ids": { "tmdb": 43 } }
                        ],
                        "shows": [],
                        "pagination": { "next_cursor": "c2" }
                    }),
                    vec![],
                );
            }
            (404, json!({ "error": "unexpected" }), vec![])
        });
        let _base = Base::set(&base);
        let (core, dir) = core_named("shelf");
        set_key(&core, "shelf-key-2468");
        let st = status(&core);
        assert_eq!(st["key"]["last4"], "2468");
        set_row(&core, &json!({ "id": 7, "on": true })).unwrap();
        assert_eq!(
            core.link.synced(|s| s.settings.get(ROWS).cloned()),
            Some(json!([{ "id": 7, "name": "My Picks", "on": true }]))
        );
        let before = seen.lock().unwrap().len();
        let movies = shelves(&core, false);
        assert_eq!(movies.len(), 1);
        assert_eq!(movies[0]["id"], "mdblist-7");
        assert_eq!(movies[0]["title"], "My Picks");
        assert_eq!(movies[0]["style"], "posters");
        let cards = movies[0]["items"].as_array().unwrap();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0]["key"], "movie:42");
        assert_eq!(cards[0]["title"], "Owned Film");
        assert_eq!(cards[0]["year"], 2020);
        assert_eq!(cards[0]["owned"], true);
        assert_eq!(cards[1]["key"], "movie:43");
        assert_eq!(cards[1]["owned"], false);
        let asked = seen.lock().unwrap();
        assert_eq!(asked.len() - before, 2, "one list page then the cursor page");
        assert!(asked.iter().any(|s| s.url.contains("/lists/7/items") && s.url.contains("cursor=c2")));
        drop(asked);
        let count = seen.lock().unwrap().len();
        assert_eq!(shelves(&core, false), movies, "list items are kept until refresh");
        assert_eq!(seen.lock().unwrap().len(), count);
        let shows = shelves(&core, true);
        assert_eq!(shows.len(), 1);
        assert_eq!(shows[0]["items"][0]["key"], "show:99");
        assert_eq!(shows[0]["items"][0]["owned"], false);
        assert_eq!(seen.lock().unwrap().len(), count, "shows came from the same cached list");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn removing_the_key_clears_the_cache_and_makes_no_call() {
        let scores = Arc::new(StdMutex::new(7.5f64));
        let score = scores.clone();
        let (base, seen) = fake(move |method, url, body| {
            if method == "POST" && url.starts_with("/rating/movie/score_average") {
                let v: Value = serde_json::from_str(body).unwrap();
                let id = v["ids"][0].clone();
                return (200, json!([{ "provider_id": id, "provider_rating": *score.lock().unwrap() }]), vec![]);
            }
            if method == "GET" && url.starts_with("/lists/user?") {
                return (200, json!([{ "id": 7, "name": "My Picks", "items": 1 }]), vec![]);
            }
            if method == "GET" && url.contains("/lists/7/items") {
                return (200, json!({ "movies": [{ "id": 42, "title": "Owned Film", "release_year": 2020, "ids": { "tmdb": 42 } }], "shows": [], "pagination": {} }), vec![]);
            }
            (404, json!({ "error": "unexpected" }), vec![])
        });
        let _base = Base::set(&base);
        let (core, dir) = core_named("remove");
        set_key(&core, "remove-key-1357");
        assert_eq!(ratings(&core, false, 42), Some(json!({ "score": 7.5 })));
        status(&core);
        set_row(&core, &json!({ "id": 7, "on": true })).unwrap();
        assert_eq!(shelves(&core, false).len(), 1);
        assert!(cache_path(&core).exists());
        let before = seen.lock().unwrap().len();
        clear_key(&core);
        let st = status(&core);
        assert_eq!(st["key"], json!({ "set": false, "last4": "" }));
        assert_eq!(st["lists"], json!([]));
        assert_eq!(st["rows"], json!([]));
        assert!(ratings(&core, false, 42).is_none());
        assert!(shelves(&core, false).is_empty());
        assert_eq!(seen.lock().unwrap().len(), before, "no request once the key is gone");
        assert!(!cache_path(&core).exists(), "and the cache is gone");
        *scores.lock().unwrap() = 6.5;
        set_key(&core, "remove-key-1357");
        assert_eq!(ratings(&core, false, 42), Some(json!({ "score": 6.5 })));
        assert_eq!(seen.lock().unwrap().len(), before + 1, "a re-added key asks afresh");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn null_and_nested_ratings_do_not_panic() {
        let (base, seen) = fake(|method, url, _| {
            if method == "POST" && url.starts_with("/rating/movie/score_average") {
                return (
                    200,
                    json!([{
                        "provider_id": "42",
                        "provider_rating": 7.5,
                        "ratings": [
                            { "source": "metacritic", "value": null, "score": null },
                            { "source": "imdb", "value": { "score": 80.5 } }
                        ]
                    }]),
                    vec![],
                );
            }
            (404, json!({ "error": "unexpected" }), vec![])
        });
        let _base = Base::set(&base);
        let (core, dir) = core_named("null-ratings");
        set_key(&core, "null-key-2222");
        assert_eq!(ratings(&core, false, 42), Some(json!({ "score": 7.5, "imdb": 80.5 })));
        assert_eq!(seen.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unrated_titles_are_remembered_and_expired_ones_dropped() {
        let (base, seen) = fake(|method, url, body| {
            if method == "POST" && url.starts_with("/rating/movie/score_average") {
                let v: Value = serde_json::from_str(body).unwrap();
                let answer: Vec<Value> = v["ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_i64)
                    .filter(|id| *id == 42 || *id == 44)
                    .map(|id| json!({ "provider_id": id.to_string(), "provider_rating": 7.0 }))
                    .collect();
                return (200, Value::Array(answer), vec![]);
            }
            (404, json!({ "error": "unexpected" }), vec![])
        });
        let _base = Base::set(&base);
        let (core, dir) = core_named("unrated");
        set_key(&core, "unrated-key-3333");
        let got = ratings_many(&core, false, &[42, 43]);
        assert_eq!(got.get(&42), Some(&json!({ "score": 7.0 })));
        assert!(!got.contains_key(&43));
        assert_eq!(seen.lock().unwrap().len(), 1);
        let got = ratings_many(&core, false, &[42, 43]);
        assert_eq!(got.get(&42), Some(&json!({ "score": 7.0 })));
        assert!(!got.contains_key(&43));
        assert_eq!(seen.lock().unwrap().len(), 1, "the unrated title is cached too");
        assert!(ratings(&core, false, 43).is_none());
        assert_eq!(seen.lock().unwrap().len(), 1);
        let state = state_at(&cache_path(&core));
        {
            let mut cached = state.lock().unwrap();
            cached.ratings.insert("movie:99".into(), Rating { at: 0, value: json!({ "score": 1.0 }) });
        }
        assert_eq!(ratings(&core, false, 44), Some(json!({ "score": 7.0 })));
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert!(!state.lock().unwrap().ratings.contains_key("movie:99"), "expired ratings are dropped before saving");
        assert!(!std::fs::read_to_string(cache_path(&core)).unwrap().contains("movie:99"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_deleted_list_is_skipped_and_remembered() {
        let (base, seen) = fake(|method, url, _| {
            if method == "GET" && url.contains("/lists/7/items") {
                return (404, json!({ "error": "Not found" }), vec![]);
            }
            if method == "GET" && url.contains("/lists/8/items") {
                return (
                    200,
                    json!({ "movies": [{ "id": 81, "title": "Eight", "release_year": 2020, "ids": { "tmdb": 81 } }], "shows": [], "pagination": {} }),
                    vec![],
                );
            }
            if method == "GET" && url.contains("/lists/9/items") {
                return (
                    200,
                    json!({ "movies": [{ "id": 91, "title": "Nine", "release_year": 2021, "ids": { "tmdb": 91 } }], "shows": [], "pagination": {} }),
                    vec![],
                );
            }
            (404, json!({ "error": "unexpected" }), vec![])
        });
        let _base = Base::set(&base);
        let (core, dir) = core_named("deleted-list");
        set_key(&core, "deleted-key-4444");
        core.link
            .put_record(
                "st",
                ROWS,
                json!([
                    { "id": 7, "name": "Gone", "on": true },
                    { "id": 8, "name": "Eight", "on": true },
                    { "id": 9, "name": "Nine", "on": true }
                ]),
            )
            .unwrap();
        let first = shelves(&core, false);
        assert_eq!(first.iter().map(|s| s["id"].as_str().unwrap()).collect::<Vec<_>>(), ["mdblist-8", "mdblist-9"]);
        assert_eq!(seen.lock().unwrap().len(), 3);
        let second = shelves(&core, false);
        assert_eq!(second, first);
        assert_eq!(seen.lock().unwrap().len(), 3, "the deleted list is not asked for again");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn switching_two_lists_at_once_keeps_both() {
        let (account, arrived) = account_server(Duration::from_millis(500));
        let (base, _seen) = fake(|method, url, _| {
            if method == "GET" && url.starts_with("/lists/user?") {
                return (
                    200,
                    json!([
                        { "id": 7, "name": "Seven", "items": 0 },
                        { "id": 8, "name": "Eight", "items": 0 }
                    ]),
                    vec![],
                );
            }
            (404, json!({ "error": "unexpected" }), vec![])
        });
        let _base = Base::set(&base);
        let (core, dir) = core_signed("two-rows", &account);
        set_key(&core, "two-rows-key-5555");
        status(&core);
        let (c1, c2) = (core.clone(), core.clone());
        let first = std::thread::spawn(move || set_row(&c1, &json!({ "id": 7, "on": true })));
        arrived.recv_timeout(Duration::from_secs(5)).expect("the first row write reached the account");
        let second = std::thread::spawn(move || set_row(&c2, &json!({ "id": 8, "on": true })));
        std::thread::sleep(Duration::from_millis(100));
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();
        let rows = rows_now(&core);
        assert_eq!(rows.len(), 2, "neither switch is lost");
        assert!(rows.iter().any(|r| r.id == 7 && r.on));
        assert!(rows.iter().any(|r| r.id == 8 && r.on));
        let _ = std::fs::remove_dir_all(dir);
    }
}
