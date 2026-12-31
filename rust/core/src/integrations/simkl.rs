//! Simkl watch history for one profile: AUTH V2 sign-in (device code for TVs, PKCE for PC/phone), pull gated on
//! `/sync/activities`, push to `/sync/history`, and scrobbles only when the player reports a user action.
//! Plain structs and short requests: no background timer, no heartbeat and no request without a connection.
//! The connection is the account "st" record `simklConnection:<profile>`; tokens are never put in a URL or an error.

use super::state::Connection;
use super::{Ack, HistoryService, Play, Pull, Service};
use crate::link::{now_ms, Link};
use crate::Core;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

const API: &str = "https://api.simkl.com";
const AUTH: &str = "https://simkl.com";
const APP_NAME: &str = "jasktv";
const AGENT: &str = concat!("jasktv/", env!("CARGO_PKG_VERSION"));
const SCOPE: &str = "media:read media:write";
/// The app's public client id comes from the build (`.local`), never from the source.
const CLIENT_ID: Option<&str> = option_env!("JASKTV_SIMKL_CLIENT_ID");
const BODY_MOST: usize = 64 << 20;
const CONNECT: Duration = Duration::from_secs(5);
const WHOLE: Duration = Duration::from_secs(15);
/// Access tokens last seven days; refresh once a day or less is left.
const REFRESH_EARLY: i64 = 24 * 3600 * 1000;
const QUIET_MOST: usize = 256;
const WATCH_BUCKETS: [&str; 5] = ["watching", "plantowatch", "hold", "completed", "dropped"];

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

fn agent() -> &'static ureq::Agent {
    static HTTP: OnceLock<ureq::Agent> = OnceLock::new();
    HTTP.get_or_init(|| {
        ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(CONNECT)
            .timeout(WHOLE)
            .user_agent(AGENT)
            .build()
    })
}

fn post_gate() -> MutexGuard<'static, ()> {
    static GATE: Mutex<()> = Mutex::new(());
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn refresh_gate() -> MutexGuard<'static, ()> {
    static GATE: Mutex<()> = Mutex::new(());
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn quiet() -> &'static Mutex<HashMap<String, i64>> {
    static QUIET: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    QUIET.get_or_init(|| Mutex::new(HashMap::new()))
}

fn base_headers() -> Vec<(String, String)> {
    vec![("User-Agent".into(), AGENT.into()), ("Accept".into(), "application/json".into())]
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", crate::search::enc(k), crate::search::enc(v))).collect::<Vec<_>>().join("&")
}

fn api_url(client_id: &str, path: &str, query: &[(&str, &str)]) -> String {
    let mut url = format!(
        "{}{}?client_id={}&app-name={}&app-version={}",
        api_base().trim_end_matches('/'),
        path,
        crate::search::enc(client_id),
        crate::search::enc(APP_NAME),
        crate::search::enc(env!("CARGO_PKG_VERSION"))
    );
    for (k, v) in query {
        url.push('&');
        url.push_str(k);
        url.push('=');
        url.push_str(&crate::search::enc(v));
    }
    url
}

/// The app's public client id, when this build was given one.
pub(crate) fn client_id() -> Result<&'static str, String> {
    CLIENT_ID.map(str::trim).filter(|id| !id.is_empty()).ok_or_else(|| "Simkl isn't set up in this build.".into())
}

/// The Simkl tokens for one sign-in. `expires_at` is local wall-clock ms, used only to refresh early.
#[derive(Clone, PartialEq)]
pub(crate) struct Tokens {
    pub token: String,
    pub refresh: String,
    pub expires_at: i64,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("token", &"<redacted>")
            .field("refresh", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// What `/oauth2/device` gives a TV to show (the user code and address) and to poll with (the device code).
#[derive(Clone, PartialEq)]
pub(crate) struct DeviceAuth {
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub device_code: String,
    pub interval: u64,
    pub expires_in: u64,
}

#[derive(Clone, PartialEq)]
pub(crate) enum DevicePoll {
    Pending,
    SlowDown,
    Expired,
    Ready(Tokens),
}

impl std::fmt::Debug for DevicePoll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DevicePoll::Pending => f.write_str("Pending"),
            DevicePoll::SlowDown => f.write_str("SlowDown"),
            DevicePoll::Expired => f.write_str("Expired"),
            DevicePoll::Ready(tokens) => f.debug_tuple("Ready").field(tokens).finish(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrobbleAction {
    Start,
    Pause,
    Stop,
}

impl ScrobbleAction {
    fn path(self) -> &'static str {
        match self {
            ScrobbleAction::Start => "/scrobble/start",
            ScrobbleAction::Pause => "/scrobble/pause",
            ScrobbleAction::Stop => "/scrobble/stop",
        }
    }
}

/// A validated `/sync/activities` answer: an object whose `all` is a timestamp or null and whose watch buckets, when
/// present, are objects. Anything else is not taken for a fresh library.
pub(crate) fn parse_activities(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    let all = o.get("all")?;
    if !(all.is_null() || all.is_string()) {
        return None;
    }
    for domain in ["tv_shows", "anime", "movies"] {
        if let Some(d) = o.get(domain) {
            if !(d.is_null() || d.is_object()) {
                return None;
            }
        }
    }
    Some(v.clone())
}

/// Whether any watchlist timestamp moved since [old]; changes to settings, ratings or custom lists ask for nothing.
pub(crate) fn watchlists_changed(old: &Value, new: &Value) -> bool {
    if old.get("all") == new.get("all") {
        return false;
    }
    for domain in ["tv_shows", "anime", "movies"] {
        for bucket in WATCH_BUCKETS {
            if old[domain][bucket] != new[domain][bucket] {
                return true;
            }
        }
    }
    false
}

fn tmdb_of(item: &Value) -> Option<i64> {
    let id = &item["ids"]["tmdb"];
    let n = match id {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    (n > 0).then_some(n)
}

fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn parse_time(v: &Value) -> Option<i64> {
    let t = time::OffsetDateTime::parse(v.as_str()?.trim(), &time::format_description::well_known::Rfc3339).ok()?;
    let ms = t.unix_timestamp().checked_mul(1000)?.checked_add(i64::from(t.millisecond()))?;
    (ms >= 0).then_some(ms)
}

fn iso_utc(ms: i64) -> Option<String> {
    if ms < 0 {
        return None;
    }
    let t = time::OffsetDateTime::from_unix_timestamp(ms / 1000).ok()?;
    let frac = ms % 1000;
    let base = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    );
    Some(if frac == 0 { format!("{base}Z") } else { format!("{base}.{frac:03}Z") })
}

/// A parsed `/sync/all-items` answer: completed movies and every watched episode with its watched_at time. Entries
/// without a TMDB id or a usable timestamp are dropped, and the same watch returned twice appears once.
pub(crate) fn parse_all_items(v: &Value) -> Option<Vec<Play>> {
    let o = v.as_object()?;
    for key in ["shows", "movies", "anime"] {
        if let Some(all) = o.get(key) {
            if !(all.is_null() || all.is_array()) {
                return None;
            }
        }
    }
    let mut plays: BTreeMap<String, Play> = BTreeMap::new();
    for key in ["shows", "anime"] {
        for item in o.get(key).and_then(Value::as_array).into_iter().flatten() {
            let Some(tmdb) = tmdb_of(&item["show"]) else { continue };
            for season in item["seasons"].as_array().into_iter().flatten() {
                let Some(s) = int_of(&season["number"]).and_then(|n| i32::try_from(n).ok()) else { continue };
                for episode in season["episodes"].as_array().into_iter().flatten() {
                    let Some(e) = int_of(&episode["number"]).and_then(|n| i32::try_from(n).ok()) else { continue };
                    let Some(at_ms) = parse_time(&episode["watched_at"]) else { continue };
                    if s < 0 || e < 0 {
                        continue;
                    }
                    let play = Play { tmdb, show: true, season: Some(s), episode: Some(e), at_ms };
                    plays.insert(play.key(), play);
                }
            }
        }
    }
    for item in o.get("movies").and_then(Value::as_array).into_iter().flatten() {
        if item["status"].as_str() != Some("completed") {
            continue;
        }
        let Some(tmdb) = tmdb_of(&item["movie"]) else { continue };
        let Some(at_ms) = parse_time(&item["last_watched_at"]) else { continue };
        let play = Play { tmdb, show: false, season: None, episode: None, at_ms };
        plays.insert(play.key(), play);
    }
    Some(plays.into_values().collect())
}

/// The `/sync/history` or `/sync/history/remove` body. One event per title or episode, dated in UTC; TMDB season
/// and episode numbers are sent with `use_tmdb_seasons` so Simkl matches its own numbering.
pub(crate) fn history_body(plays: &[Play]) -> Value {
    let mut movies: BTreeMap<i64, i64> = BTreeMap::new();
    let mut shows: BTreeMap<i64, BTreeMap<i32, BTreeMap<i32, i64>>> = BTreeMap::new();
    for play in plays {
        if play.tmdb <= 0 || play.at_ms < 0 {
            continue;
        }
        if play.show {
            let (Some(s), Some(e)) = (play.season, play.episode) else { continue };
            if s < 0 || e < 0 {
                continue;
            }
            let at = shows.entry(play.tmdb).or_default().entry(s).or_default().entry(e).or_insert(play.at_ms);
            *at = (*at).max(play.at_ms);
        } else {
            let at = movies.entry(play.tmdb).or_insert(play.at_ms);
            *at = (*at).max(play.at_ms);
        }
    }
    let mut body = Map::new();
    let list_movies: Vec<Value> = movies
        .iter()
        .filter_map(|(tmdb, at)| Some(json!({ "ids": { "tmdb": tmdb.to_string() }, "watched_at": iso_utc(*at)? })))
        .collect();
    if !list_movies.is_empty() {
        body.insert("movies".into(), Value::Array(list_movies));
    }
    let mut list_shows = Vec::new();
    for (tmdb, seasons) in &shows {
        let mut season_list = Vec::new();
        for (s, episodes) in seasons {
            let list: Vec<Value> = episodes
                .iter()
                .filter_map(|(e, at)| Some(json!({ "number": e, "watched_at": iso_utc(*at)? })))
                .collect();
            if !list.is_empty() {
                season_list.push(json!({ "number": s, "episodes": list }));
            }
        }
        if !season_list.is_empty() {
            list_shows.push(json!({
                "ids": { "tmdb": tmdb.to_string() },
                "use_tmdb_seasons": true,
                "seasons": season_list
            }));
        }
    }
    if !list_shows.is_empty() {
        body.insert("shows".into(), Value::Array(list_shows));
    }
    Value::Object(body)
}

/// The body for one scrobble event: a movie, or a show with its episode, and progress 0-100 with two decimals.
pub(crate) fn scrobble_body(play: &Play, progress: f64) -> Value {
    let percent = if progress.is_finite() { progress.clamp(0.0, 100.0) } else { 0.0 };
    let rounded = (percent * 100.0).round() / 100.0;
    let mut body = Map::new();
    if play.tmdb > 0 && !play.show {
        body.insert("movie".into(), json!({ "ids": { "tmdb": play.tmdb.to_string() } }));
    } else if play.tmdb > 0 {
        if let (Some(s), Some(e)) = (play.season, play.episode) {
            body.insert("show".into(), json!({ "ids": { "tmdb": play.tmdb.to_string() } }));
            body.insert("episode".into(), json!({ "season": s, "number": e }));
        }
    }
    body.insert("progress".into(), json!(rounded));
    Value::Object(body)
}

/// The PKCE verifier: 32 random bytes, base64url without padding (43 characters).
pub(crate) fn pkce_verifier() -> String {
    jasktv_engine::crypto::random_secret(32)
}

/// S256 challenge of [verifier], base64url without padding.
pub(crate) fn pkce_challenge(verifier: &str) -> String {
    use base64::Engine as _;
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

/// The browser consent address for AUTH V2's authorization code flow with PKCE.
pub(crate) fn authorize_url(client_id: &str, redirect_uri: &str, state: &str, verifier: &str) -> String {
    format!(
        "{AUTH}/oauth2/authorize?client_id={}&redirect_uri={}&response_type=code&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
        crate::search::enc(client_id),
        crate::search::enc(redirect_uri),
        crate::search::enc(SCOPE),
        crate::search::enc(state),
        pkce_challenge(verifier)
    )
}

/// Fresh state, verifier and browser address for PC/phone sign-in; keep the verifier until the redirect returns.
pub(crate) fn pkce_start(client_id: &str, redirect_uri: &str) -> (String, String, String) {
    let state = jasktv_engine::random_hex(16);
    let verifier = pkce_verifier();
    let url = authorize_url(client_id, redirect_uri, &state, &verifier);
    (state, verifier, url)
}

fn wait_ms(error: Option<&str>, retry_after: Option<&str>) -> i64 {
    // Simkl's per-second 429 clears in about a second and carries the daily reset in Retry-After; do not wait hours.
    if error == Some("rate_limit") {
        return 1_000;
    }
    let secs = retry_after.and_then(|h| h.trim().parse::<u64>().ok()).unwrap_or(60).clamp(1, 7 * 24 * 3600);
    i64::try_from(secs.saturating_mul(1000)).unwrap_or(i64::MAX)
}

struct Reply {
    status: u16,
    body: Vec<u8>,
    retry_after: Option<String>,
}

impl Reply {
    fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    fn error_code(&self) -> Option<String> {
        self.json().and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
    }
}

fn raw_call(method: &str, url: &str, headers: &[(String, String)], body: Option<(&str, &[u8])>) -> Result<Reply, String> {
    let _post = if method == "POST" { Some(post_gate()) } else { None };
    let mut request = match method {
        "GET" => agent().get(url),
        "POST" => agent().post(url),
        _ => return Err("Simkl request method isn't supported.".into()),
    };
    for (name, value) in headers {
        request = request.set(name, value);
    }
    let called = match body {
        Some((kind, bytes)) => request.set("Content-Type", kind).send_bytes(bytes),
        None => request.call(),
    };
    let response = match called {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(ureq::Error::Transport(_)) => return Err("Couldn't reach Simkl.".into()),
    };
    let status = response.status();
    let retry_after = response.header("Retry-After").map(str::to_string);
    let mut bytes = Vec::new();
    if response.into_reader().take((BODY_MOST as u64) + 1).read_to_end(&mut bytes).is_err() {
        return Err("Simkl stopped answering.".into());
    }
    if bytes.len() > BODY_MOST {
        return Err("Simkl's answer was too large.".into());
    }
    Ok(Reply { status, body: bytes, retry_after })
}

fn token_reply(pairs: &[(&str, &str)]) -> Result<Reply, String> {
    let body = form(pairs);
    let url = format!("{}/oauth2/token", api_base().trim_end_matches('/'));
    raw_call("POST", &url, &base_headers(), Some(("application/x-www-form-urlencoded", body.as_bytes())))
}

fn tokens_from(body: &Value, now: i64) -> Result<Tokens, String> {
    let token = body["access_token"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("Simkl didn't answer properly.")?;
    let refresh = body["refresh_token"].as_str().map(str::trim).unwrap_or("").to_string();
    let expires_in = body["expires_in"].as_i64().filter(|n| *n > 0).ok_or("Simkl didn't answer properly.")?;
    Ok(Tokens { token: token.to_string(), refresh, expires_at: now.saturating_add(expires_in.saturating_mul(1000)) })
}

fn token_status_error(reply: &Reply) -> String {
    match reply.status {
        429 => {
            let secs = ((wait_ms(reply.error_code().as_deref(), reply.retry_after.as_deref()) + 999) / 1000).max(1);
            format!("Simkl is busy; try again in {secs} seconds.")
        }
        400 | 401 => "Simkl didn't accept the sign-in.".into(),
        code => format!("Simkl answered with HTTP {code}."),
    }
}

/// Start AUTH V2's device flow: an eight-character code and the address to approve it at.
pub(crate) fn device_start(client_id: &str) -> Result<DeviceAuth, String> {
    let body = form(&[("client_id", client_id), ("scope", SCOPE)]);
    let url = format!("{}/oauth2/device", api_base().trim_end_matches('/'));
    let reply = raw_call("POST", &url, &base_headers(), Some(("application/x-www-form-urlencoded", body.as_bytes())))?;
    if reply.status != 200 {
        return Err(token_status_error(&reply));
    }
    let v = reply.json().ok_or("Simkl didn't answer properly.")?;
    let device_code = v["device_code"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("Simkl didn't answer properly.")?.to_string();
    let user_code = v["user_code"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("Simkl didn't answer properly.")?.to_string();
    let plain = v["verification_uri"].as_str().map(str::trim).filter(|s| s.starts_with("https://")).map(str::to_string);
    let complete = v["verification_uri_complete"].as_str().map(str::trim).filter(|s| s.starts_with("https://")).map(str::to_string);
    let (verification_uri, verification_uri_complete) = match (plain, complete) {
        (Some(p), Some(c)) => (p, c),
        (Some(p), None) => {
            let c = format!("{p}?user_code={}", crate::search::enc(&user_code));
            (p, c)
        }
        (None, Some(c)) => {
            let p = c.split('?').next().filter(|s| s.starts_with("https://")).unwrap_or(AUTH).to_string();
            (p, c)
        }
        (None, None) => return Err("Simkl didn't give a sign-in address.".into()),
    };
    let interval = v["interval"].as_u64().filter(|n| *n > 0).unwrap_or(5).min(60);
    let expires_in = v["expires_in"].as_u64().filter(|n| *n > 0).unwrap_or(900).min(24 * 3600);
    Ok(DeviceAuth { user_code, verification_uri, verification_uri_complete, device_code, interval, expires_in })
}

/// Check once whether the device code was approved; the caller keeps polling at [DeviceAuth::interval] until
/// [DeviceAuth::expires_in] and shows Pending as "waiting", SlowDown as "wait five seconds more".
pub(crate) fn device_poll(client_id: &str, device_code: &str, now: i64) -> Result<DevicePoll, String> {
    if device_code.trim().is_empty() {
        return Err("Simkl sign-in has no device code.".into());
    }
    let pairs = [
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("client_id", client_id),
        ("device_code", device_code),
    ];
    let reply = token_reply(&pairs)?;
    match reply.status {
        200 => {
            let v = reply.json().ok_or("Simkl didn't answer properly.")?;
            Ok(DevicePoll::Ready(tokens_from(&v, now)?))
        }
        400 => match reply.error_code().as_deref() {
            Some("authorization_pending") => Ok(DevicePoll::Pending),
            Some("slow_down") => Ok(DevicePoll::SlowDown),
            Some("expired_token") => Ok(DevicePoll::Expired),
            _ => Err("Simkl didn't accept the sign-in.".into()),
        },
        429 => Err(token_status_error(&reply)),
        _ => Err(token_status_error(&reply)),
    }
}

/// Exchange an authorization code (with its PKCE verifier) for tokens.
pub(crate) fn exchange_code(client_id: &str, code: &str, verifier: &str, redirect_uri: &str, now: i64) -> Result<Tokens, String> {
    let pairs = [
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ];
    let reply = token_reply(&pairs)?;
    if reply.status != 200 {
        return Err(token_status_error(&reply));
    }
    let v = reply.json().ok_or("Simkl didn't answer properly.")?;
    tokens_from(&v, now)
}

/// Get a fresh access token with a refresh token. Simkl usually returns the same refresh token; if it returns a new
/// one, [Simkl::refresh_connection] stores it.
pub(crate) fn refresh_tokens(client_id: &str, refresh: &str, now: i64) -> Result<Tokens, String> {
    if refresh.trim().is_empty() {
        return Err("Simkl needs signing in again.".into());
    }
    let pairs = [("grant_type", "refresh_token"), ("client_id", client_id), ("refresh_token", refresh)];
    let reply = token_reply(&pairs)?;
    if reply.status != 200 {
        return Err(token_status_error(&reply));
    }
    let v = reply.json().ok_or("Simkl didn't answer properly.")?;
    tokens_from(&v, now)
}

/// The signed-in Simkl user's name for showing in Settings; empty when it can't be read.
pub(crate) fn fetch_user(client_id: &str, token: &str) -> String {
    let url = api_url(client_id, "/users/settings", &[]);
    let mut headers = base_headers();
    headers.push(("Authorization".into(), format!("Bearer {token}")));
    let Ok(reply) = raw_call("GET", &url, &headers, None) else { return String::new() };
    if reply.status != 200 {
        return String::new();
    }
    let Some(v) = reply.json() else { return String::new() };
    clean_text(v["user"]["name"].as_str().map(str::trim).unwrap_or(""), 64)
}

fn clean_text(raw: &str, most: usize) -> String {
    raw.chars().filter(|c| !c.is_control()).take(most).collect()
}

fn read_connection(link: &Link, profile: &str) -> Option<Connection> {
    let raw = link.synced(|s| s.settings.get(&Service::Simkl.connection_key(profile)).cloned())?;
    let conn: Connection = serde_json::from_value(raw).ok()?;
    (!conn.token.trim().is_empty()).then_some(conn)
}

fn write_connection(link: &Link, profile: &str, conn: &Connection) -> Result<(), String> {
    let value = serde_json::to_value(conn).map_err(|_| "Couldn't save Simkl's sign-in.".to_string())?;
    link.put_record("st", &Service::Simkl.connection_key(profile), value).map_err(|_| "Couldn't save Simkl's sign-in.".to_string())
}

/// Store the [`Connection`] for [profile] in `simklConnection:<profile>`; serialises with token refresh.
pub(crate) fn save_connection(link: &Link, profile: &str, conn: &Connection) -> Result<(), String> {
    if conn.token.trim().is_empty() {
        return Err("Simkl needs a sign-in token.".into());
    }
    let _gate = refresh_gate();
    write_connection(link, profile, conn)
}

/// Sign out this profile and forget its tokens. No request: the server's revoke always answers 200 anyway.
pub(crate) fn disconnect(link: &Arc<Link>, profile: &str) -> Result<(), String> {
    let _gate = refresh_gate();
    super::state::disconnect(&super::state::LinkStore::from_link(link.clone()), Service::Simkl, profile)
        .map_err(|_| "Couldn't remove Simkl's sign-in.".to_string())?;
    quiet().lock().unwrap_or_else(|e| e.into_inner()).remove(&format!("{}|{}", api_base(), profile));
    Ok(())
}

/// Finish a sign-in: read the account name (best effort) and store the connection for [profile].
pub(crate) fn connect(link: &Link, profile: &str, tokens: &Tokens, client_id: &str) -> Result<Connection, String> {
    let user = fetch_user(client_id, &tokens.token);
    let conn = Connection {
        token: tokens.token.clone(),
        refresh: tokens.refresh.clone(),
        expires_at: tokens.expires_at,
        user,
    };
    save_connection(link, profile, &conn)?;
    super::state::invalidate(link, Service::Simkl, profile);
    Ok(conn)
}

fn needs_refresh(conn: &Connection, now: i64) -> bool {
    conn.expires_at > 0 && now.saturating_add(REFRESH_EARLY) >= conn.expires_at
}

fn reply_error(reply: &Reply) -> String {
    match reply.status {
        429 => {
            let secs = ((wait_ms(reply.error_code().as_deref(), reply.retry_after.as_deref()) + 999) / 1000).max(1);
            format!("Simkl is busy; try again in {secs} seconds.")
        }
        412 => "Simkl refused this app's sign-in.".into(),
        code => format!("Simkl answered with HTTP {code}."),
    }
}

/// One profile's Simkl connection. Reads its tokens from the account record on every call, so another device's
/// reconnect is noticed; only one request is made at a time by the existing per-profile sync worker.
pub(crate) struct Simkl {
    link: Arc<Link>,
    profile: String,
    client_id: String,
}

impl Simkl {
    /// Open a Simkl adapter for [profile] when a non-empty connection exists.
    pub(crate) fn from_link(link: &Arc<Link>, profile: &str, client_id: &str) -> Option<Simkl> {
        read_connection(link, profile)?;
        Some(Simkl { link: link.clone(), profile: profile.to_string(), client_id: client_id.to_string() })
    }

    fn connection(&self) -> Option<Connection> {
        read_connection(&self.link, &self.profile)
    }

    fn quiet_key(&self) -> String {
        format!("{}|{}", api_base(), self.profile)
    }

    fn check_quiet(&self) -> Result<(), String> {
        let now = now_ms();
        let key = self.quiet_key();
        let mut map = quiet().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(until) = map.get(&key).copied() {
            if until > now {
                let secs = ((until - now + 999) / 1000).max(1);
                return Err(format!("Simkl is busy; try again in {secs} seconds."));
            }
            map.remove(&key);
        }
        Ok(())
    }

    fn set_quiet(&self, wait: i64) {
        if wait <= 0 {
            return;
        }
        let until = now_ms().saturating_add(wait);
        let key = self.quiet_key();
        let mut map = quiet().lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= QUIET_MOST {
            let now = now_ms();
            map.retain(|_, t| *t > now);
            while map.len() >= QUIET_MOST {
                let Some(oldest) = map.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone()) else { break };
                map.remove(&oldest);
            }
        }
        map.insert(key, until);
    }

    /// Only the device holding the profile's sync lease may replace the grant's access token: a refresh invalidates
    /// the token every other device is holding. Without an account or a live lease held elsewhere, this device may.
    fn may_refresh(&self) -> bool {
        let Some((me, _)) = self.link.identity() else { return true };
        let Some(lease) = self.link.shared("lease", &Service::Simkl.lease_key(&self.profile)) else { return true };
        let holder = lease["holder"].as_str().unwrap_or("");
        let until = lease["until"].as_i64().unwrap_or(0);
        holder.is_empty() || holder == me.as_str() || until <= self.link.server_now()
    }

    fn refresh_connection(&self, stale: &Connection) -> Result<Connection, String> {
        let _gate = refresh_gate();
        let current = self.connection().ok_or_else(|| "Not connected to Simkl.".to_string())?;
        // Another thread refreshed or the person reconnected while we waited for the gate.
        if current.token != stale.token || current.refresh != stale.refresh {
            return Ok(current);
        }
        if current.refresh.trim().is_empty() {
            return Err("Simkl needs signing in again.".into());
        }
        if !self.may_refresh() {
            return Err("Another device is syncing Simkl.".into());
        }
        let got = refresh_tokens(&self.client_id, &current.refresh, now_ms())?;
        let still = self.connection().ok_or_else(|| "Not connected to Simkl.".to_string())?;
        if still.token != current.token || still.refresh != current.refresh {
            return Ok(still);
        }
        let refresh = if got.refresh.trim().is_empty() { current.refresh.clone() } else { got.refresh };
        let next = Connection { token: got.token, refresh, expires_at: got.expires_at, user: current.user.clone() };
        write_connection(&self.link, &self.profile, &next)?;
        Ok(next)
    }

    fn ready_connection(&self, early: bool) -> Result<Connection, String> {
        let conn = self.connection().ok_or_else(|| "Not connected to Simkl.".to_string())?;
        let now = now_ms();
        let due = conn.token.trim().is_empty() || (early && needs_refresh(&conn, now));
        if !due || conn.refresh.trim().is_empty() {
            return Ok(conn);
        }
        match self.refresh_connection(&conn) {
            Ok(next) => Ok(next),
            Err(e) if !conn.token.trim().is_empty() && conn.expires_at > now => Ok(conn),
            Err(e) => Err(e),
        }
    }

    fn api_request(&self, token: &str, method: &str, path: &str, query: &[(&str, &str)], body: Option<&Value>) -> Result<Reply, String> {
        let url = api_url(&self.client_id, path, query);
        let mut headers = base_headers();
        headers.push(("Authorization".into(), format!("Bearer {token}")));
        let text = body.map(|v| v.to_string());
        let payload = text.as_deref().map(|t| ("application/json", t.as_bytes()));
        raw_call(method, &url, &headers, payload)
    }

    fn finish(&self, reply: Reply) -> Result<Reply, String> {
        if reply.status == 429 {
            let wait = wait_ms(reply.error_code().as_deref(), reply.retry_after.as_deref());
            self.set_quiet(wait);
            let secs = ((wait + 999) / 1000).max(1);
            return Err(format!("Simkl is busy; try again in {secs} seconds."));
        }
        if reply.status == 401 {
            return Err("Simkl didn't accept the sign-in.".into());
        }
        if reply.status == 400 && reply.error_code().as_deref() == Some("RATE_LIMIT") {
            return Err("Simkl is busy; try again shortly.".into());
        }
        Ok(reply)
    }

    fn with_auth(&self, ask: impl Fn(&str) -> Result<Reply, String>) -> Result<Reply, String> {
        self.with_auth_opt(true, ask)
    }

    /// `early`: refresh a day before expiry (the sync owner may); a direct scrobble only refreshes after a 401 so it
    /// doesn't replace the token while another device holds the sync lease.
    fn with_auth_opt(&self, early: bool, ask: impl Fn(&str) -> Result<Reply, String>) -> Result<Reply, String> {
        self.check_quiet()?;
        let conn = self.ready_connection(early)?;
        let reply = ask(&conn.token)?;
        if reply.status == 401 {
            let next = self.refresh_connection(&conn)?;
            let retry = ask(&next.token)?;
            if retry.status == 401 {
                return Err("Simkl didn't accept the sign-in.".into());
            }
            return self.finish(retry);
        }
        self.finish(reply)
    }

    fn pull_for(&self, cursor: Option<&Value>) -> Result<Pull, String> {
        if self.connection().is_none() {
            return Ok(Pull::default());
        }
        let old = cursor.and_then(parse_activities);
        let reply = self.with_auth(|token| self.api_request(token, "GET", "/sync/activities", &[], None))?;
        if reply.status != 200 {
            return Err(reply_error(&reply));
        }
        let snap = reply.json().and_then(|v| parse_activities(&v)).ok_or("Simkl didn't answer properly.")?;
        let changed = old.as_ref().is_none_or(|o| watchlists_changed(o, &snap));
        if !changed {
            return Ok(Pull { plays: Vec::new(), cursor: Some(snap) });
        }
        let mut query: Vec<(&str, &str)> = vec![("extended", "full"), ("episode_watched_at", "yes"), ("include_all_episodes", "yes")];
        let from = old.as_ref().and_then(|o| o.get("all")).and_then(Value::as_str).filter(|s| !s.is_empty());
        if let Some(from) = from {
            query.push(("date_from", from));
        }
        let reply = self.with_auth(|token| self.api_request(token, "GET", "/sync/all-items", &query, None))?;
        if reply.status != 200 {
            if reply.status == 400 && reply.error_code().as_deref() == Some("max_items") {
                return Err("Simkl couldn't send the whole library in one answer.".into());
            }
            return Err(reply_error(&reply));
        }
        let value = reply.json().ok_or("Simkl didn't answer properly.")?;
        let plays = parse_all_items(&value).ok_or("Simkl didn't answer properly.")?;
        Ok(Pull { plays, cursor: Some(snap) })
    }

    fn push_for(&self, plays: &[Play]) -> Result<Ack, String> {
        if plays.is_empty() || self.connection().is_none() {
            return Ok(Ack::default());
        }
        let body = history_body(plays);
        if body.as_object().is_none_or(Map::is_empty) {
            return Ok(Ack::default());
        }
        let reply = self.with_auth(|token| self.api_request(token, "POST", "/sync/history", &[], Some(&body)))?;
        if reply.status == 409 {
            return Ok(Ack::default());
        }
        if !(200..300).contains(&reply.status) {
            return Err(reply_error(&reply));
        }
        let value = reply.json().ok_or("Simkl didn't answer properly.")?;
        if !value.is_object() {
            return Err("Simkl didn't answer properly.".into());
        }
        Ok(Ack { cursor: None, rejected: simkl_rejected(&value, plays) })
    }

    fn remove_for(&self, plays: &[Play]) -> Result<Ack, String> {
        if plays.is_empty() || self.connection().is_none() {
            return Ok(Ack::default());
        }
        let body = history_body(plays);
        if body.as_object().is_none_or(Map::is_empty) {
            return Ok(Ack::default());
        }
        let reply = self.with_auth(|token| self.api_request(token, "POST", "/sync/history/remove", &[], Some(&body)))?;
        if reply.status == 404 {
            return Ok(Ack::default());
        }
        if !(200..300).contains(&reply.status) {
            return Err(reply_error(&reply));
        }
        Ok(Ack { cursor: None, rejected: Vec::new() })
    }

    /// Report one player action to Simkl: start, pause or stop. Simkl advances progress itself between these, so
    /// nothing is sent on a timer; a stop at 80% or more is what marks the item watched.
    pub(crate) fn scrobble(&self, action: ScrobbleAction, play: &Play, progress: f64) -> Result<(), String> {
        if self.connection().is_none() {
            return Ok(());
        }
        if play.tmdb <= 0 || (play.show && (play.season.is_none() || play.episode.is_none())) {
            return Ok(());
        }
        let body = scrobble_body(play, progress);
        let reply = self.with_auth_opt(false, |token| self.api_request(token, "POST", action.path(), &[], Some(&body)))?;
        if reply.status == 409 && action == ScrobbleAction::Stop {
            // Already marked watched within the hour: soft success, no retry.
            return Ok(());
        }
        if !(200..300).contains(&reply.status) {
            return Err(reply_error(&reply));
        }
        let value = reply.json().ok_or("Simkl didn't answer properly.")?;
        if !value.is_object() {
            return Err("Simkl didn't answer properly.".into());
        }
        Ok(())
    }
}

fn item_tmdb(item: &Value) -> Option<i64> {
    let id = item["ids"]["tmdb"].as_i64()
        .or_else(|| item["movie"]["ids"]["tmdb"].as_i64())
        .or_else(|| item["show"]["ids"]["tmdb"].as_i64())
        .or_else(|| item["ids"]["tmdb"].as_str().and_then(|s| s.trim().parse().ok()))
        .or_else(|| item["movie"]["ids"]["tmdb"].as_str().and_then(|s| s.trim().parse().ok()))
        .or_else(|| item["show"]["ids"]["tmdb"].as_str().and_then(|s| s.trim().parse().ok()));
    id.filter(|n| *n > 0)
}

/// The submitted plays Simkl put in `not_found`; an entry without a TMDB id rejects the whole batch so none is lost.
fn simkl_rejected(body: &Value, plays: &[Play]) -> Vec<Play> {
    let Some(nf) = body.get("not_found") else { return Vec::new(); };
    if nf.is_null() { return Vec::new(); }
    let Some(obj) = nf.as_object() else { return plays.to_vec(); };
    let mut movies = BTreeSet::new();
    for item in obj.get("movies").and_then(Value::as_array).into_iter().flatten() {
        match item_tmdb(item) {
            Some(id) => { movies.insert(id); }
            None => return plays.to_vec(),
        }
    }
    let mut whole_shows = BTreeSet::new();
    let mut episodes: BTreeSet<(i64, i32, i32)> = BTreeSet::new();
    for item in obj.get("shows").and_then(Value::as_array).into_iter().flatten() {
        let Some(id) = item_tmdb(item) else { return plays.to_vec(); };
        let seasons = item["seasons"].as_array().filter(|a| !a.is_empty());
        let Some(seasons) = seasons else { whole_shows.insert(id); continue; };
        let mut listed = false;
        for season in seasons {
            let Some(number) = season["number"].as_i64().and_then(|n| i32::try_from(n).ok()) else { continue; };
            for ep in season["episodes"].as_array().into_iter().flatten() {
                if let Some(n) = ep["number"].as_i64().and_then(|n| i32::try_from(n).ok()) {
                    episodes.insert((id, number, n));
                    listed = true;
                }
            }
        }
        if !listed { whole_shows.insert(id); }
    }
    for item in obj.get("episodes").and_then(Value::as_array).into_iter().flatten() {
        let show = item_tmdb(item).or_else(|| item["show"]["ids"]["tmdb"].as_i64());
        let season = item["season"].as_i64().and_then(|n| i32::try_from(n).ok());
        let episode = item["episode"].as_i64().or_else(|| item["number"].as_i64()).and_then(|n| i32::try_from(n).ok());
        match (show, season, episode) {
            (Some(id), Some(s), Some(e)) if id > 0 => { episodes.insert((id, s, e)); }
            _ => return plays.to_vec(),
        }
    }
    plays.iter().filter(|p| {
        if p.show {
            whole_shows.contains(&p.tmdb)
                || p.season.zip(p.episode).is_some_and(|(s, e)| episodes.contains(&(p.tmdb, s, e)))
        } else {
            movies.contains(&p.tmdb)
        }
    }).cloned().collect()
}

impl HistoryService for Simkl {
    fn pull(&self, _profile: &str, cursor: Option<&Value>) -> Result<Pull, String> {
        self.pull_for(cursor)
    }

    fn push(&self, _profile: &str, plays: &[Play]) -> Result<Ack, String> {
        self.push_for(plays)
    }

    fn remove(&self, _profile: &str, plays: &[Play]) -> Result<Ack, String> {
        self.remove_for(plays)
    }
}

/// Open the Simkl adapter for one profile when it has a connection and this build has a client id.
pub(crate) fn open(core: &Arc<Core>, profile: &str) -> Option<Box<dyn HistoryService>> {
    let client = client_id().ok()?;
    Simkl::from_link(&core.link, profile, client).map(|s| Box::new(s) as Box<dyn HistoryService>)
}

/// Report a player action for [profile] without a connection doing anything.
pub(crate) fn scrobble(core: &Arc<Core>, profile: &str, action: ScrobbleAction, play: &Play, progress: f64) -> Result<(), String> {
    if read_connection(&core.link, profile).is_none() {
        return Ok(());
    }
    let client = client_id()?;
    match Simkl::from_link(&core.link, profile, client) {
        Some(s) => s.scrobble(action, play, progress),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::state;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;

    #[derive(Clone, Debug)]
    struct Seen {
        method: String,
        url: String,
        body: String,
        headers: Vec<(String, String)>,
    }

    fn head(name: &str, value: &str) -> tiny_http::Header {
        tiny_http::Header::from_bytes(name, value).unwrap()
    }

    fn fake(
        mut handle: impl FnMut(&str, &str, &str, &[(String, String)]) -> (u16, Value, Vec<(String, String)>) + Send + 'static,
    ) -> (String, Arc<StdMutex<Vec<Seen>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let method = request.method().as_str().to_string();
                let url = request.url().to_string();
                let headers: Vec<(String, String)> = request
                    .headers()
                    .iter()
                    .map(|h| (h.field.as_str().as_str().to_ascii_lowercase(), h.value.as_str().to_string()))
                    .collect();
                let mut body = String::new();
                let _ = request.as_reader().read_to_string(&mut body);
                log.lock().unwrap().push(Seen { method: method.clone(), url: url.clone(), body: body.clone(), headers: headers.clone() });
                let (status, value, extra) = handle(&method, &url, &body, &headers);
                let mut reply = tiny_http::Response::from_string(value.to_string())
                    .with_status_code(status)
                    .with_header(head("Content-Type", "application/json"));
                for (name, value) in extra {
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

    fn temp_link(name: &str) -> Arc<Link> {
        let dir = std::env::temp_dir().join(format!(
            "jasktv-simkl-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Link::load(dir.join("state.json"), "", 7000, "full", vec![])
    }

    fn connect_test(link: &Arc<Link>, profile: &str, token: &str, refresh: &str, expires_at: i64) {
        save_connection(link, profile, &Connection { token: token.into(), refresh: refresh.into(), expires_at, user: "sam".into() }).unwrap();
    }

    fn header<'a>(seen: &'a Seen, name: &str) -> Option<&'a str> {
        seen.headers.iter().find(|(k, _)| k.as_str() == name).map(|(_, v)| v.as_str())
    }

    fn path(url: &str) -> &str {
        url.split('?').next().unwrap_or(url)
    }

    fn snapshot(all: &str) -> Value {
        json!({
            "all": all,
            "tv_shows": { "watching": "2026-05-14T06:00:00Z", "completed": "2026-05-14T06:00:00Z" },
            "anime": {},
            "movies": { "completed": "2026-05-14T06:00:00Z" }
        })
    }

    #[test]
    fn unchanged_activities_make_no_delta_request_and_requests_carry_the_app_identity() {
        let (base, seen) = fake(|method, url, _body, _headers| match (method, path(url)) {
            ("GET", "/sync/activities") => (200, snapshot("2026-05-14T07:12:20Z"), vec![]),
            ("GET", "/sync/all-items") => (
                200,
                json!({ "movies": [{ "status": "completed", "last_watched_at": "2000-01-01T00:00:00Z", "movie": { "ids": { "tmdb": "238" } } }] }),
                vec![],
            ),
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let link = temp_link("unchanged");
        connect_test(&link, "main", "at", "rt", now_ms() + 7 * 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        let first = s.pull("main", None).unwrap();
        assert_eq!(first.plays.len(), 1);
        assert_eq!(iso_utc(first.plays[0].at_ms).as_deref(), Some("2000-01-01T00:00:00Z"));
        let second = s.pull("main", first.cursor.as_ref()).unwrap();
        assert!(second.plays.is_empty());
        assert_eq!(second.cursor, first.cursor, "the snapshot is kept while activities don't move");
        let calls = seen.lock().unwrap();
        let deltas = calls.iter().filter(|r| path(&r.url) == "/sync/all-items").count();
        assert_eq!(deltas, 1, "an unchanged activities answer asks for no delta");
        let act = calls.iter().find(|r| path(&r.url) == "/sync/activities").unwrap();
        assert!(act.url.contains("client_id=client-test"));
        assert!(act.url.contains("app-name=jasktv"));
        assert!(act.url.contains(&format!("app-version={}", crate::search::enc(env!("CARGO_PKG_VERSION")))));
        assert_eq!(header(act, "authorization"), Some("Bearer at"));
        assert!(header(act, "user-agent").is_some_and(|u| u.starts_with("jasktv/")));
    }

    #[test]
    fn parse_all_items_keeps_one_play_per_watch_and_drops_incomplete_entries() {
        let v = json!({
            "movies": [
                { "status": "completed", "last_watched_at": "2000-01-01T00:00:00Z", "movie": { "ids": { "tmdb": "238" } } },
                { "status": "completed", "last_watched_at": "2000-01-01T00:00:00Z", "movie": { "ids": { "tmdb": 238 } } },
                { "status": "plantowatch", "last_watched_at": null, "movie": { "ids": { "tmdb": "99" } } },
                { "status": "completed", "last_watched_at": "2000-01-01T00:00:00Z", "movie": { "ids": {} } }
            ],
            "shows": [{
                "show": { "ids": { "tmdb": "1399" } },
                "seasons": [{
                    "number": 1,
                    "episodes": [
                        { "number": 1, "watched_at": "2000-01-01T00:00:01Z" },
                        { "number": 1, "watched_at": "2000-01-01T00:00:01Z" },
                        { "number": 2, "watched_at": null }
                    ]
                }]
            }],
            "anime": []
        });
        let plays = parse_all_items(&v).unwrap();
        assert_eq!(
            plays,
            vec![
                Play { tmdb: 238, show: false, season: None, episode: None, at_ms: 946_684_800_000 },
                Play { tmdb: 1399, show: true, season: Some(1), episode: Some(1), at_ms: 946_684_801_000 },
            ]
        );
        assert!(parse_activities(&json!({ "all": 5 })).is_none());
        assert!(parse_activities(&json!([])).is_none());
        assert!(parse_all_items(&json!([])).is_none());
        assert!(parse_all_items(&json!({ "movies": "nonsense" })).is_none());
    }

    #[test]
    fn history_body_sends_one_dated_event_per_title_and_episode() {
        let plays = [
            Play { tmdb: 238, show: false, season: None, episode: None, at_ms: 946_684_800_000 },
            Play { tmdb: 238, show: false, season: None, episode: None, at_ms: 946_684_800_123 },
            Play { tmdb: 1399, show: true, season: Some(1), episode: Some(1), at_ms: 946_684_801_000 },
            Play { tmdb: 1399, show: true, season: None, episode: None, at_ms: 946_684_802_000 },
        ];
        assert_eq!(
            history_body(&plays),
            json!({
                "movies": [{ "ids": { "tmdb": "238" }, "watched_at": "2000-01-01T00:00:00.123Z" }],
                "shows": [{
                    "ids": { "tmdb": "1399" },
                    "use_tmdb_seasons": true,
                    "seasons": [{ "number": 1, "episodes": [{ "number": 1, "watched_at": "2000-01-01T00:00:01Z" }] }]
                }]
            })
        );
    }

    #[test]
    fn a_snapshot_is_saved_only_after_its_library_request_succeeds_and_nonsense_is_an_error() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let n = attempts.clone();
        let moved = Arc::new(AtomicUsize::new(0));
        let snap = moved.clone();
        let (base, seen) = fake(move |_method, url, _body, _headers| match path(url) {
            "/sync/activities" => {
                if snap.load(Ordering::SeqCst) == 0 {
                    (200, snapshot("2026-05-14T07:12:20Z"), vec![])
                } else {
                    let mut next = snapshot("2026-05-14T08:12:20Z");
                    next["tv_shows"]["watching"] = json!("2026-05-14T08:00:00Z");
                    (200, next, vec![])
                }
            }
            "/sync/all-items" => {
                let k = n.fetch_add(1, Ordering::SeqCst);
                if k == 0 {
                    (500, json!({ "error": "server_error" }), vec![])
                } else if k == 1 {
                    (200, json!({ "movies": [{ "status": "completed", "last_watched_at": "2000-01-01T00:00:00Z", "movie": { "ids": { "tmdb": "238" } } }] }), vec![])
                } else {
                    (200, json!([]), vec![])
                }
            }
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let link = temp_link("snapshot");
        connect_test(&link, "main", "at", "rt", now_ms() + 7 * 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        assert!(s.pull("main", None).is_err(), "a failed first library pull saves nothing");
        let ok = s.pull("main", None).unwrap();
        assert!(ok.cursor.is_some() && ok.plays.len() == 1);
        {
            let calls = seen.lock().unwrap();
            let delta_calls: Vec<_> = calls.iter().filter(|r| path(&r.url) == "/sync/all-items").collect();
            assert_eq!(delta_calls.len(), 2);
            assert!(!delta_calls[1].url.contains("date_from="), "the failed pull left no snapshot to send date_from from");
        }
        moved.store(1, Ordering::SeqCst);
        assert!(s.pull("main", ok.cursor.as_ref()).is_err(), "a 200 answer of the wrong shape is not an empty library");
        let calls = seen.lock().unwrap();
        let last = calls.iter().filter(|r| path(&r.url) == "/sync/all-items").last().unwrap();
        assert!(last.url.contains("date_from=2026-05-14T07%3A12%3A20Z"), "the old snapshot dates the delta");
    }

    #[test]
    fn scrobbles_go_out_only_on_user_actions_and_never_from_a_timer() {
        let (base, seen) = fake(|method, url, _body, _headers| match (method, path(url)) {
            ("POST", "/scrobble/start") => (200, json!({ "action": "start", "progress": 0 }), vec![]),
            ("POST", "/scrobble/pause") => (200, json!({ "action": "pause", "progress": 45.5 }), vec![]),
            ("POST", "/scrobble/stop") => (200, json!({ "action": "pause", "progress": 30 }), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let link = temp_link("scrobble");
        connect_test(&link, "main", "at", "rt", now_ms() + 7 * 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        let film = Play { tmdb: 603, show: false, season: None, episode: None, at_ms: 0 };
        std::thread::sleep(Duration::from_millis(40));
        assert!(seen.lock().unwrap().is_empty(), "opening a connection sends nothing until someone acts");
        s.scrobble(ScrobbleAction::Start, &film, 0.0).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(seen.lock().unwrap().len(), 1, "no heartbeat appears while playback is idle");
        s.scrobble(ScrobbleAction::Pause, &film, 45.5).unwrap();
        s.scrobble(ScrobbleAction::Stop, &film, 30.0).unwrap();
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls.iter().map(|r| path(&r.url)).collect::<Vec<_>>(), ["/scrobble/start", "/scrobble/pause", "/scrobble/stop"]);
        for call in calls.iter() {
            assert!(call.url.contains("client_id=client-test"));
            assert!(header(call, "content-type").is_some_and(|v| v.starts_with("application/json")));
            assert!(call.body.contains("\"progress\""));
        }
        assert!(calls.iter().all(|r| path(&r.url) != "/sync/history"));
    }

    #[test]
    fn a_stop_at_eighty_percent_or_more_sends_watched_once_and_a_duplicate_is_soft_success() {
        let status = Arc::new(AtomicUsize::new(200));
        let reply = status.clone();
        let (base, seen) = fake(move |method, url, _body, _headers| match (method, path(url)) {
            ("POST", "/scrobble/stop") if reply.load(Ordering::SeqCst) == 200 => {
                (200, json!({ "action": "scrobble", "progress": 95 }), vec![])
            }
            ("POST", "/scrobble/stop") => (409, json!({ "error": "already_watched", "watched_at": "2026-05-08T14:00:00Z" }), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let link = temp_link("watched");
        connect_test(&link, "main", "at", "rt", now_ms() + 7 * 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        let ep = Play { tmdb: 1399, show: true, season: Some(1), episode: Some(2), at_ms: 0 };
        s.scrobble(ScrobbleAction::Stop, &ep, 95.0).unwrap();
        {
            let calls = seen.lock().unwrap();
            assert_eq!(calls.len(), 1, "a high stop marks watched once, with no follow-up history write");
            assert_eq!(path(&calls[0].url), "/scrobble/stop");
            let body: Value = serde_json::from_str(&calls[0].body).unwrap();
            assert_eq!(body, json!({ "show": { "ids": { "tmdb": "1399" } }, "episode": { "season": 1, "number": 2 }, "progress": 95.0 }));
            assert_eq!(header(&calls[0], "authorization"), Some("Bearer at"));
        }
        status.store(409, Ordering::SeqCst);
        s.scrobble(ScrobbleAction::Stop, &ep, 95.0).unwrap();
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 2, "the duplicate stop is accepted without retrying or writing history");
        assert!(calls.iter().all(|r| path(&r.url) == "/scrobble/stop"));
    }

    #[test]
    fn a_401_refreshes_once_and_a_rotated_refresh_token_replaces_the_old_one() {
        let refreshes = Arc::new(StdMutex::new(Vec::<String>::new()));
        let list = refreshes.clone();
        let tokens = Arc::new(AtomicUsize::new(0));
        let count = tokens.clone();
        let (base, seen) = fake(move |method, url, body, headers| match (method, path(url)) {
            ("POST", "/oauth2/token") => {
                list.lock().unwrap().push(body.to_string());
                let k = count.fetch_add(1, Ordering::SeqCst);
                let (at, rt) = if k == 0 { ("at2", "rt2") } else { ("at3", "rt3") };
                (200, json!({ "access_token": at, "token_type": "Bearer", "expires_in": 604800, "refresh_token": rt }), vec![])
            }
            ("GET", "/sync/activities") => {
                let auth = headers.iter().find(|(k, _)| k == "authorization").map(|(_, v)| v.as_str()).unwrap_or("");
                if auth == "Bearer old" {
                    (401, json!({ "error": "user_token_failed" }), vec![])
                } else {
                    (200, snapshot("2026-05-14T07:12:20Z"), vec![])
                }
            }
            ("GET", "/sync/all-items") => (200, json!({}), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let link = temp_link("refresh");
        connect_test(&link, "main", "old", "rt1", now_ms() + 7 * 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        let first = s.pull("main", None).unwrap();
        assert!(first.cursor.is_some());
        let saved = read_connection(&link, "main").unwrap();
        assert_eq!((saved.token.as_str(), saved.refresh.as_str(), saved.user.as_str()), ("at2", "rt2", "sam"));
        assert!(saved.expires_at > now_ms(), "the new expiry was stored");
        // The access token now looks expired, so the next request refreshes proactively with the rotated token.
        save_connection(&link, "main", &Connection { expires_at: now_ms() - 1000, ..saved }).unwrap();
        s.pull("main", first.cursor.as_ref()).unwrap();
        let bodies = refreshes.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].contains("grant_type=refresh_token") && bodies[0].contains("refresh_token=rt1"));
        assert!(bodies[1].contains("refresh_token=rt2"), "the rotated refresh token was stored and used");
        let saved = read_connection(&link, "main").unwrap();
        assert_eq!((saved.token.as_str(), saved.refresh.as_str(), saved.user.as_str()), ("at3", "rt3", "sam"));
        let calls = seen.lock().unwrap();
        let delta = calls.iter().filter(|r| path(&r.url) == "/sync/all-items").count();
        assert_eq!(delta, 1, "the rotated token was accepted without another library call");
        assert!(calls.iter().any(|r| path(&r.url) == "/sync/activities" && header(r, "authorization") == Some("Bearer old")));
        assert!(calls.iter().any(|r| path(&r.url) == "/sync/activities" && header(r, "authorization") == Some("Bearer at2")));
    }

    #[test]
    fn a_429_honours_retry_after_and_does_not_ask_again_until_it_passes() {
        assert_eq!(wait_ms(Some("user_limit_exceeded"), Some("120")), 120_000);
        assert_eq!(wait_ms(Some("rate_limit"), Some("45000")), 1_000, "a per-second 429 ignores the daily reset header");
        let (base, seen) = fake(|_method, _url, _body, _headers| {
            (429, json!({ "error": "user_limit_exceeded" }), vec![("Retry-After".into(), "120".into())])
        });
        let _base = Base::set(&base);
        let link = temp_link("busy");
        connect_test(&link, "main", "at", "rt", now_ms() + 7 * 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        let first = s.pull("main", None).unwrap_err();
        assert!(first.contains("Simkl is busy") && first.contains("120"), "the wait is plain and exact: {first}");
        let second = s.pull("main", None).unwrap_err();
        assert!(second.contains("Simkl is busy"));
        assert_eq!(seen.lock().unwrap().len(), 1, "the Retry-After window blocks another request");
    }

    #[test]
    fn a_push_leaves_a_missing_title_unacknowledged_for_retry() {
        let missing = Arc::new(AtomicUsize::new(0));
        let flag = missing.clone();
        let (base, seen) = fake(move |method, url, _body, _headers| match (method, path(url)) {
            ("POST", "/sync/history") => {
                if flag.load(Ordering::SeqCst) == 0 {
                    (201, json!({ "added": { "movies": 1, "shows": 0, "episodes": 0 }, "not_found": { "movies": [], "shows": [], "episodes": [] } }), vec![])
                } else {
                    (201, json!({ "added": { "movies": 0 }, "not_found": { "movies": [{ "title": "x" }], "shows": [], "episodes": [] } }), vec![])
                }
            }
            ("POST", "/sync/history/remove") => (200, json!({}), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let link = temp_link("push");
        connect_test(&link, "main", "at", "rt", now_ms() + 7 * 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        let film = Play { tmdb: 238, show: false, season: None, episode: None, at_ms: 946_684_800_000 };
        s.push("main", &[film.clone()]).unwrap();
        s.remove("main", &[film.clone()]).unwrap();
        missing.store(1, Ordering::SeqCst);
        assert_eq!(s.push("main", &[film.clone()]).unwrap().rejected, vec![film], "a missing title is not marked sent");
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 3);
        let sent: Value = serde_json::from_str(&calls[0].body).unwrap();
        assert_eq!(sent, history_body(&[Play { tmdb: 238, show: false, season: None, episode: None, at_ms: 946_684_800_000 }]));
        assert_eq!(path(&calls[1].url), "/sync/history/remove");
    }

    struct SyncStore {
        settings: StdMutex<std::collections::BTreeMap<String, Value>>,
        positions: StdMutex<Vec<(String, Value)>>,
    }

    impl state::Store for SyncStore {
        fn setting(&self, key: &str) -> Option<Value> {
            self.settings.lock().unwrap().get(key).cloned()
        }

        fn settings_with_prefix(&self, prefix: &str) -> Vec<(String, Value)> {
            self.settings.lock().unwrap().iter().filter(|(k, _)| k.starts_with(prefix)).map(|(k, v)| (k.clone(), v.clone())).collect()
        }

        fn put_setting(&self, key: &str, value: Value) -> Result<(), String> {
            self.settings.lock().unwrap().insert(key.into(), value);
            Ok(())
        }

        fn remove_setting(&self, key: &str) -> Result<(), String> {
            self.settings.lock().unwrap().remove(key);
            Ok(())
        }

        fn shared(&self, _coll: &str, _key: &str) -> Option<Value> {
            None
        }

        fn put_shared(&self, _coll: &str, _key: &str, _value: Value) -> Result<(), String> {
            Ok(())
        }

        fn wp_for(&self, _profile: &str) -> Vec<(String, Value)> {
            self.positions.lock().unwrap().clone()
        }

        fn put_watched(&self, _profile: &str, _plays: &[Play]) -> Result<(), String> {
            Ok(())
        }

        fn now(&self) -> i64 {
            1_000_000
        }

        fn device(&self) -> String {
            "device-a".into()
        }

        fn rank(&self) -> i64 {
            3
        }

        fn account(&self) -> bool {
            false
        }

        fn profile_exists(&self, _profile: &str) -> bool {
            true
        }

        fn catch_up(&self) -> bool {
            true
        }

        fn put_unwatched(&self, _profile: &str, _plays: &[Play]) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_missing_title_let_the_sync_save_sent_marks_cursor_and_process_removals() {
        let (base, seen) = fake(|method, url, _body, _headers| match (method, path(url)) {
            ("GET", "/sync/activities") => (200, snapshot("2026-05-14T07:12:20Z"), vec![]),
            ("GET", "/sync/all-items") => (
                200,
                json!({ "movies": [{ "status": "completed", "last_watched_at": "1970-01-01T00:00:01Z", "movie": { "ids": { "tmdb": "999" } } }] }),
                vec![],
            ),
            ("POST", "/sync/history") => (
                201,
                json!({ "added": { "movies": 2 }, "not_found": { "movies": [], "shows": [], "episodes": [] } }),
                vec![],
            ),
            ("POST", "/sync/history/remove") => (200, json!({}), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let link = temp_link("sync-job");
        connect_test(&link, "main", "at", "rt", now_ms() + 7 * 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        let mut settings = BTreeMap::new();
        settings.insert("simklConnection:main".to_string(), json!({ "token": "at", "refresh": "rt", "expiresAt": now_ms() + 7 * 86_400_000, "user": "sam" }));
        settings.insert(
            "simklState:main".to_string(),
            json!({
                "cursor": null,
                "sent": {},
                "pending": [{ "id": "movie:999", "tmdb": 999, "show": false, "season": null, "episode": null, "at_ms": 1000, "remove": true, "confirm": true }],
                "lastError": null,
                "lastSync": null
            }),
        );
        let store = SyncStore {
            settings: StdMutex::new(settings),
            positions: StdMutex::new(vec![
                ("movie|tmdb|238".into(), json!({ "p": 1, "d": 1, "t": 1000 })),
                ("movie|tmdb|239".into(), json!({ "p": 1, "d": 1, "t": 1000 })),
            ]),
        };
        state::sync_job(&store, Service::Simkl, "main", &s).unwrap();
        let meta = state::Store::setting(&store, "simklState:main").unwrap();
        assert_eq!(meta["cursor"], snapshot("2026-05-14T07:12:20Z"), "the activities snapshot is saved after the push");
        assert!(meta["lastError"].is_null());
        let sent = state::Store::settings_with_prefix(&store, "simklSent:main:");
        assert_eq!(sent.len(), 3, "one sent mark per title: the removal's tombstone wins its same-time tie with the pulled watch");
        for key in ["movie:238|1000", "movie:239|1000", "movie:999|1000|remove"] {
            assert!(sent.iter().any(|(k, v)| k == &format!("simklSent:main:{key}") && v == &json!(true)), "missing sent mark {key}");
        }
        assert!(!sent.iter().any(|(k, _)| k.as_str() == "simklSent:main:movie:999|1000"), "the watch mark is pruned by its same-time tie-breaking tombstone");
        {
            let calls = seen.lock().unwrap();
            let remove = calls.iter().filter(|r| path(&r.url) == "/sync/history/remove").collect::<Vec<_>>();
            assert_eq!(remove.len(), 1, "the confirmed removal runs after the acknowledged push");
            let body: Value = serde_json::from_str(&remove[0].body).unwrap();
            assert_eq!(body["movies"][0]["ids"]["tmdb"], "999");
        }
        state::sync_job(&store, Service::Simkl, "main", &s).unwrap();
        let calls = seen.lock().unwrap();
        assert_eq!(calls.iter().filter(|r| path(&r.url) == "/sync/history").count(), 1, "a later sync does not resend the acknowledged batch");
        assert_eq!(calls.iter().filter(|r| path(&r.url) == "/sync/history/remove").count(), 1, "the removal is not sent twice");
    }

    #[test]
    fn debug_output_hides_simkl_tokens() {
        let tokens = Tokens { token: "secret-access".into(), refresh: "secret-refresh".into(), expires_at: 42 };
        let ready = format!("{:?}", DevicePoll::Ready(tokens.clone()));
        assert!(ready.contains("Ready") && ready.contains("expires_at: 42"), "debug shows the shape: {ready}");
        assert!(!ready.contains("secret-access") && !ready.contains("secret-refresh"), "tokens never appear in debug output: {ready}");
        let plain = format!("{tokens:?}");
        assert!(plain.contains("42") && !plain.contains("secret-access") && !plain.contains("secret-refresh"), "tokens alone are redacted: {plain}");
        assert_eq!(format!("{:?}", DevicePoll::Pending), "Pending");
    }

    #[test]
    fn pkce_matches_the_rfc_vector_and_the_device_flow_waits_then_reads_tokens() {
        assert_eq!(pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(pkce_verifier().len(), 43);
        let (state, verifier, url) = pkce_start("client-test", "https://app.example/cb");
        assert!(state.len() >= 16 && verifier.len() >= 43);
        assert!(url.starts_with("https://simkl.com/oauth2/authorize?"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains(&format!("code_challenge={}", pkce_challenge(&verifier))));
        assert!(url.contains("redirect_uri=https%3A%2F%2Fapp.example%2Fcb"));
        assert!(url.contains("scope=media%3Aread%20media%3Awrite"));
        let polls = Arc::new(AtomicUsize::new(0));
        let poll = polls.clone();
        let (base, seen) = fake(move |method, url, _body, _headers| match (method, path(url)) {
            ("POST", "/oauth2/device") => (
                200,
                json!({
                    "device_code": "dev-secret",
                    "user_code": "BDWP-HQPK",
                    "verification_uri": "https://simkl.com/pin",
                    "verification_uri_complete": "https://simkl.com/pin?user_code=BDWP-HQPK",
                    "expires_in": 900,
                    "interval": 5
                }),
                vec![],
            ),
            ("POST", "/oauth2/token") => match poll.fetch_add(1, Ordering::SeqCst) {
                0 => (400, json!({ "error": "authorization_pending" }), vec![]),
                1 => (400, json!({ "error": "slow_down" }), vec![]),
                2 => (400, json!({ "error": "expired_token" }), vec![]),
                _ => (200, json!({ "access_token": "at", "token_type": "Bearer", "expires_in": 604800, "refresh_token": "rt" }), vec![]),
            },
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let auth = device_start("client-test").unwrap();
        assert_eq!(auth.user_code, "BDWP-HQPK");
        assert_eq!(auth.verification_uri_complete, "https://simkl.com/pin?user_code=BDWP-HQPK");
        assert_eq!((auth.interval, auth.expires_in), (5, 900));
        {
            let calls = seen.lock().unwrap();
            assert_eq!(calls[0].url, "/oauth2/device");
            assert!(calls[0].body.contains("scope=media%3Aread%20media%3Awrite"));
        }
        assert_eq!(device_poll("client-test", "dev-secret", 1_000_000).unwrap(), DevicePoll::Pending);
        assert_eq!(device_poll("client-test", "dev-secret", 1_000_000).unwrap(), DevicePoll::SlowDown);
        assert_eq!(device_poll("client-test", "dev-secret", 1_000_000).unwrap(), DevicePoll::Expired);
        let ready = device_poll("client-test", "dev-secret", 1_000_000).unwrap();
        assert_eq!(ready, DevicePoll::Ready(Tokens { token: "at".into(), refresh: "rt".into(), expires_at: 1_000_000 + 604_800_000 }));
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 5);
        assert!(calls.iter().all(|c| header(c, "user-agent").is_some_and(|u| u.starts_with("jasktv/"))));
        assert!(calls[1].body.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"));
        assert!(!calls[1].body.contains("client_secret"), "public clients send no secret");
    }

    #[test]
    fn a_connection_round_trips_in_the_account_record_and_disconnect_removes_it() {
        let link = temp_link("record");
        let conn = Connection { token: "at".into(), refresh: "rt".into(), expires_at: 1234, user: "sam".into() };
        save_connection(&link, "main", &conn).unwrap();
        let raw = link.synced(|s| s.settings.get("simklConnection:main").cloned()).unwrap();
        assert_eq!(raw, json!({ "token": "at", "refresh": "rt", "expiresAt": 1234, "user": "sam" }));
        assert_eq!(read_connection(&link, "main"), Some(conn));
        disconnect(&link, "main").unwrap();
        assert!(read_connection(&link, "main").is_none());
    }

    #[test]
    fn push_returns_the_entries_simkl_did_not_find() {
        let (base, _seen) = fake(|method, url, _body, _headers| match (method, path(url)) {
            ("POST", "/sync/history") => (
                200,
                json!({ "added": { "movies": 1 }, "not_found": { "movies": [{ "ids": { "tmdb": "999" } }], "shows": [], "episodes": [] } }),
                vec![],
            ),
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let link = temp_link("rejected");
        connect_test(&link, "main", "at", "rt", now_ms() + 7 * 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        let good = Play { tmdb: 238, show: false, season: None, episode: None, at_ms: 1000 };
        let bad = Play { tmdb: 999, show: false, season: None, episode: None, at_ms: 1000 };
        let ack = s.push("main", &[good.clone(), bad.clone()]).unwrap();
        assert_eq!(ack.rejected, vec![bad], "only the entry Simkl said it did not find is unresolved");
    }

    #[test]
    fn disconnecting_during_a_simkl_refresh_cannot_put_the_connection_back() {
        let gate = Arc::new((StdMutex::new((false, false)), std::sync::Condvar::new()));
        let g = gate.clone();
        let (base, _seen) = fake(move |method, url, _body, _headers| match (method, path(url)) {
            ("POST", "/oauth2/token") => {
                let (lock, cv) = &*g;
                let mut s = lock.lock().unwrap();
                s.0 = true;
                cv.notify_all();
                while !s.1 {
                    s = cv.wait(s).unwrap();
                }
                (200, json!({ "access_token": "a2", "token_type": "Bearer", "expires_in": 604800, "refresh_token": "r2" }), vec![])
            }
            _ => (404, json!({}), vec![]),
        });
        let _base = Base::set(&base);
        let link = temp_link("refresh-disconnect");
        connect_test(&link, "main", "a1", "r1", now_ms() + 86_400_000);
        let s = Simkl::from_link(&link, "main", "client-test").unwrap();
        let stale = read_connection(&link, "main").unwrap();
        let control_gate = gate.clone();
        let disconnect_link = link.clone();
        let control = std::thread::spawn(move || {
            let (lock, cv) = &*control_gate;
            let mut g = lock.lock().unwrap();
            while !g.0 {
                g = cv.wait(g).unwrap();
            }
            drop(g);
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let disconnector = std::thread::spawn(move || {
                let r = crate::integrations::disconnect_link(&disconnect_link, Service::Simkl, "main");
                let _ = done_tx.send(r);
            });
            let _ = done_rx.recv_timeout(std::time::Duration::from_millis(300));
            let (lock, cv) = &*control_gate;
            let mut g = lock.lock().unwrap();
            g.1 = true;
            cv.notify_all();
            drop(g);
            disconnector.join().unwrap();
        });
        let _ = s.refresh_connection(&stale);
        control.join().unwrap();
        assert!(read_connection(&link, "main").is_none(), "the refreshed token was saved after disconnect");
    }

}
