//! Trakt: device sign-in, single-use token refresh, watched history pull/push and playback scrobbles for one profile.
//!
//! The client id comes from the build (`JASKTV_TRAKT_CLIENT_ID`, like the OpenSubtitles key) and is never a person's
//! secret. Tokens live only in the account "st" record `traktConnection:<profile>`; refresh exchanges serialise per profile, only
//! run while this device may hold the sync lease and catch up the account first, replacing both tokens in one write
//! because Trakt's refresh token is single-use. No token, URL or device code is put in
//! an error, a log line or a request sent anywhere else. Pull uses `/sync/last_activities` to skip an unchanged watched
//! read, pushes only after the sync worker's pull, and treats a duplicate scrobble's 409 as already recorded.

use super::state::Connection;
use super::{Ack, HistoryService, Play, Pull, Service};
use crate::link::Link;
use crate::Core;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const API: &str = "https://api.trakt.tv";
const AUTH: &str = "https://auth.trakt.tv";
const CLIENT_ID: Option<&str> = option_env!("JASKTV_TRAKT_CLIENT_ID");
/// Trakt requires a redirect_uri when refreshing even for an app signed in by the device flow; set it to the URI
/// registered for the app when it isn't the out-of-band one.
fn redirect_uri() -> &'static str {
    option_env!("JASKTV_TRAKT_REDIRECT_URI").unwrap_or("urn:ietf:wg:oauth:2.0:oob")
}
const UA: &str = concat!("zedTV/", env!("CARGO_PKG_VERSION"));
const BODY_MOST: usize = 4 << 20;
/// Refresh a minute before expiry so a request in flight doesn't race the expiry.
const REFRESH_MARGIN_MS: i64 = 60_000;
const COOLDOWN_MOST_S: u64 = 86_400;
/// How many looked-up episode ids are kept; a full cache is emptied before taking more.
const EPISODE_IDS_MOST: usize = 256;

fn now_ms() -> i64 {
    #[cfg(test)]
    if let Some(at) = TEST_NOW.with(|c| c.get()) {
        return at;
    }
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_millis()).ok()).unwrap_or(0)
}

#[cfg(test)]
thread_local! {
    static TEST_NOW: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

fn env_client_id() -> Option<String> {
    CLIENT_ID.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn epoch_ms(text: &str) -> Option<i64> {
    let t = time::OffsetDateTime::parse(text.trim(), &time::format_description::well_known::Rfc3339).ok()?;
    let ms = t.unix_timestamp().checked_mul(1000)?.checked_add(i64::from(t.millisecond()))?;
    (ms >= 0).then_some(ms)
}

/// Trakt takes UTC ISO 8601 dates; format one without needing the time crate's formatting feature.
fn rfc3339(at_ms: i64) -> Option<String> {
    if at_ms < 0 {
        return None;
    }
    let secs = at_ms / 1000;
    let millis = at_ms % 1000;
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    Some(format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"))
}

/// `GET /sync/watched/movies` or `/sync/watched/shows`: each watched movie is one play at its last watch, and each
/// watched episode under a show's seasons is one play at its own (or its season's/show's) last watch.
pub(crate) fn parse_watched(v: Value) -> Vec<Play> {
    let mut out = Vec::new();
    let Some(items) = v.as_array() else { return out };
    for item in items {
        if let Some(movie) = item.get("movie") {
            let Some(tmdb) = movie["ids"]["tmdb"].as_i64().filter(|id| *id > 0) else { continue };
            if item["plays"].as_i64().unwrap_or(1) <= 0 {
                continue;
            }
            let Some(at_ms) = item["last_watched_at"].as_str().and_then(epoch_ms) else { continue };
            out.push(Play { tmdb, show: false, season: None, episode: None, at_ms });
            continue;
        }
        let Some(show) = item.get("show") else { continue };
        let Some(tmdb) = show["ids"]["tmdb"].as_i64().filter(|id| *id > 0) else { continue };
        let show_at = item["last_watched_at"].as_str().and_then(epoch_ms);
        for season in item["seasons"].as_array().into_iter().flatten() {
            let Some(s) = season["number"].as_i64().and_then(|n| i32::try_from(n).ok()).filter(|n| *n >= 0) else { continue };
            let season_at = season["last_watched_at"].as_str().and_then(epoch_ms);
            for episode in season["episodes"].as_array().into_iter().flatten() {
                let Some(e) = episode["number"].as_i64().and_then(|n| i32::try_from(n).ok()).filter(|n| *n > 0) else { continue };
                if episode["plays"].as_i64().unwrap_or(1) <= 0 {
                    continue;
                }
                let Some(at_ms) = episode["last_watched_at"].as_str().and_then(epoch_ms).or(season_at).or(show_at) else { continue };
                out.push(Play { tmdb, show: true, season: Some(s), episode: Some(e), at_ms });
            }
        }
    }
    out
}

/// `GET /sync/playback`: the paused positions Trakt keeps, as each play and its progress percentage (1–100).
pub(crate) fn parse_playback(v: Value) -> Vec<(Play, f64)> {
    let mut out = Vec::new();
    let Some(items) = v.as_array() else { return out };
    for item in items {
        let Some(progress) = item["progress"].as_f64().filter(|p| p.is_finite() && *p > 0.0 && *p <= 100.0) else { continue };
        let Some(at_ms) = item["paused_at"].as_str().and_then(epoch_ms) else { continue };
        if let Some(movie) = item.get("movie") {
            let Some(tmdb) = movie["ids"]["tmdb"].as_i64().filter(|id| *id > 0) else { continue };
            out.push((Play { tmdb, show: false, season: None, episode: None, at_ms }, progress));
            continue;
        }
        let Some(show) = item.get("show") else { continue };
        let Some(episode) = item.get("episode") else { continue };
        let Some(tmdb) = show["ids"]["tmdb"].as_i64().filter(|id| *id > 0) else { continue };
        let Some(s) = episode["season"].as_i64().and_then(|n| i32::try_from(n).ok()).filter(|n| *n >= 0) else { continue };
        let Some(e) = episode["number"].as_i64().and_then(|n| i32::try_from(n).ok()).filter(|n| *n > 0) else { continue };
        out.push((Play { tmdb, show: true, season: Some(s), episode: Some(e), at_ms }, progress));
    }
    out
}

/// `POST /sync/history` (and `/sync/history/remove`): films by TMDB id and episodes grouped under their show's TMDB
/// id and season, each with the real `watched_at` so Trakt records when it was watched instead of now.
pub(crate) fn history_body(plays: &[Play]) -> Value {
    let mut movies: BTreeSet<(i64, String)> = BTreeSet::new();
    let mut shows: BTreeMap<i64, BTreeMap<i32, BTreeMap<i32, BTreeSet<String>>>> = BTreeMap::new();
    for play in plays {
        if play.tmdb <= 0 || play.at_ms < 0 {
            continue;
        }
        let Some(at) = rfc3339(play.at_ms) else { continue };
        if play.show {
            let (Some(season), Some(episode)) = (play.season, play.episode) else { continue };
            if season < 0 || episode <= 0 {
                continue;
            }
            shows.entry(play.tmdb).or_default().entry(season).or_default().entry(episode).or_default().insert(at);
        } else {
            movies.insert((play.tmdb, at));
        }
    }
    let movie_items: Vec<Value> = movies.into_iter().map(|(tmdb, at)| json!({ "ids": { "tmdb": tmdb }, "watched_at": at })).collect();
    let show_items: Vec<Value> = shows
        .into_iter()
        .map(|(tmdb, seasons)| {
            let seasons: Vec<Value> = seasons
                .into_iter()
                .map(|(number, episodes)| {
                    let episodes: Vec<Value> = episodes
                        .into_iter()
                        .flat_map(|(number, times)| times.into_iter().map(move |at| json!({ "number": number, "watched_at": at })))
                        .collect();
                    json!({ "number": number, "episodes": episodes })
                })
                .collect();
            json!({ "ids": { "tmdb": tmdb }, "seasons": seasons })
        })
        .collect();
    json!({ "movies": movie_items, "shows": show_items })
}

fn cooldowns() -> &'static Mutex<HashMap<String, Instant>> {
    static COOLS: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    COOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn still_waiting(key: &str) -> bool {
    let now = Instant::now();
    let mut map = cooldowns().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(key) {
        Some(until) if now < *until => true,
        Some(_) => {
            map.remove(key);
            false
        }
        None => false,
    }
}

fn pause_for(key: &str, retry_after: Option<&str>) {
    let secs = retry_after.and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(30).clamp(1, COOLDOWN_MOST_S);
    let until = Instant::now() + Duration::from_secs(secs);
    cooldowns().lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string(), until);
}

fn clear_pause(key: &str) {
    cooldowns().lock().unwrap_or_else(|e| e.into_inner()).remove(key);
}

fn agent() -> ureq::Agent {
    static HTTP: OnceLock<ureq::Agent> = OnceLock::new();
    HTTP.get_or_init(|| {
        ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .user_agent(UA)
            .build()
    })
    .clone()
}

struct Answer {
    status: u16,
    body: Value,
    retry_after: Option<String>,
}

#[derive(Clone)]
struct Pending {
    device_code: String,
    user_code: String,
    interval_ms: i64,
    expires_at: i64,
    next_poll: i64,
    in_flight: bool,
    api: String,
    auth: String,
    client_id: String,
}

fn devices() -> &'static Mutex<HashMap<String, Pending>> {
    static DEVICES: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    DEVICES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Clear the in-flight mark of a poll that ended without saving or removing the flow, leaving any newer flow alone.
fn poll_finished(profile: &str, device_code: &str) {
    let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = map.get_mut(profile).filter(|p| p.device_code == device_code) {
        p.in_flight = false;
    }
}

/// Trakt's episode id by API address, show and episode, so start, pause and stop look it up once.
fn episode_ids() -> &'static Mutex<HashMap<String, i64>> {
    static IDS: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    IDS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
fn clear_episode_ids() {
    episode_ids().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

#[derive(Clone)]
pub(crate) struct Trakt {
    link: Arc<Link>,
    api: String,
    auth: String,
    client_id: String,
}

fn read_connection(link: &Link, profile: &str) -> Result<Connection, String> {
    let key = Service::Trakt.connection_key(profile);
    let value = link.synced(|s| s.settings.get(&key).cloned()).ok_or_else(|| "Trakt isn't connected.".to_string())?;
    serde_json::from_value::<Connection>(value).map_err(|_| "Trakt's connection is unreadable; connect again.".to_string())
}

fn token_connection(body: &Value, user: &str, now: i64) -> Result<Connection, String> {
    let token = body.get("access_token").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        .ok_or_else(|| "Trakt didn't return an access token.".to_string())?;
    let refresh = body.get("refresh_token").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        .ok_or_else(|| "Trakt didn't return a refresh token.".to_string())?;
    let expires_in = body.get("expires_in").and_then(Value::as_i64).filter(|n| *n > 0 && *n <= 30 * 86_400)
        .ok_or_else(|| "Trakt returned an unexpected token lifetime.".to_string())?;
    Ok(Connection {
        token: token.to_string(),
        refresh: refresh.to_string(),
        expires_at: now.saturating_add(expires_in.saturating_mul(1000)),
        user: user.to_string(),
    })
}

impl Trakt {
    fn configured(core: &Arc<Core>) -> Result<Self, String> {
        let client_id = env_client_id().ok_or_else(|| "Trakt isn't set up in this build.".to_string())?;
        Ok(Trakt { link: core.link.clone(), api: API.to_string(), auth: AUTH.to_string(), client_id })
    }

    fn write_connection(&self, profile: &str, conn: &Connection) -> Result<(), String> {
        let value = serde_json::to_value(conn).map_err(|_| "couldn't save the Trakt connection.".to_string())?;
        self.link.put_record("st", &Service::Trakt.connection_key(profile), value)
    }

    fn call(&self, method: &str, url: &str, token: Option<&str>, body: Option<&Value>) -> Result<Answer, String> {
        let http = agent();
        let mut req = match method {
            "GET" => http.get(url),
            "POST" => http.post(url),
            _ => return Err("Trakt request method isn't supported.".into()),
        };
        req = req
            .set("Accept", "application/json")
            .set("Content-Type", "application/json")
            .set("User-Agent", UA)
            .set("trakt-api-key", &self.client_id)
            .set("trakt-api-version", "2");
        if let Some(token) = token {
            req = req.set("Authorization", &format!("Bearer {token}"));
        }
        let sent = match (method, body) {
            ("POST", Some(value)) => req.send_string(&value.to_string()),
            ("POST", None) => req.send_string(""),
            _ => req.call(),
        };
        let response = match sent {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(_)) => return Err("Couldn't reach Trakt.".into()),
        };
        let status = response.status();
        let retry_after = response.header("Retry-After").map(str::to_string);
        let mut bytes = Vec::new();
        if response.into_reader().take(BODY_MOST as u64 + 1).read_to_end(&mut bytes).is_err() {
            return Err("Trakt didn't answer properly.".into());
        }
        if bytes.len() > BODY_MOST {
            return Err("Trakt returned too much data.".into());
        }
        let body = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
        Ok(Answer { status, body, retry_after })
    }

    fn request(&self, profile: &str, method: &str, url: &str, token: Option<&str>, body: Option<&Value>) -> Result<Answer, String> {
        let key = format!("{}|{profile}", self.api);
        if still_waiting(&key) {
            return Err("Trakt is busy; try again later.".into());
        }
        let answer = self.call(method, url, token, body)?;
        if answer.status == 429 {
            pause_for(&key, answer.retry_after.as_deref());
            return Err("Trakt is busy; try again later.".into());
        }
        if (200..300).contains(&answer.status) {
            clear_pause(&key);
        }
        Ok(answer)
    }

    fn api_call(&self, profile: &str, method: &str, path: &str, token: Option<&str>, body: Option<&Value>) -> Result<Answer, String> {
        self.request(profile, method, &format!("{}{}", self.api.trim_end_matches('/'), path), token, body)
    }

    fn auth_call(&self, profile: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Answer, String> {
        self.request(profile, method, &format!("{}{}", self.auth.trim_end_matches('/'), path), None, body)
    }

    fn status_error(&self, status: u16) -> String {
        match status {
            401 | 403 => "Trakt needs you to connect again.".into(),
            429 => "Trakt is busy; try again later.".into(),
            code => format!("Trakt answered with HTTP {code}."),
        }
    }

    /// Only the device holding the profile's sync lease may replace the access token: a refresh invalidates the token
    /// every other device is holding. Without an account or a live lease held elsewhere, this device may.
    fn may_refresh(&self, profile: &str) -> bool {
        let Some((me, _)) = self.link.identity() else { return true };
        let Some(lease) = self.link.shared("lease", &Service::Trakt.lease_key(profile)) else { return true };
        let holder = lease["holder"].as_str().unwrap_or("");
        let until = lease["until"].as_i64().unwrap_or(0);
        holder.is_empty() || holder == me.as_str() || until <= self.link.server_now()
    }

    /// One refresh at a time per profile, so a token is spent once, while another profile's exchange isn't held up.
    pub(crate) fn refresh_lock(profile: &str) -> Arc<Mutex<()>> {
        static REFRESH: Mutex<Vec<(String, Arc<Mutex<()>>)>> = Mutex::new(Vec::new());
        let mut all = REFRESH.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, lock)) = all.iter().find(|(p, _)| p == profile) {
            return lock.clone();
        }
        let lock = Arc::new(Mutex::new(()));
        all.push((profile.to_string(), lock.clone()));
        lock
    }

    /// Exchange the single-use refresh token under a per-profile lock, replacing both tokens in the stored connection.
    /// Catch up the account first and on 400/401: another device may have spent the token we hold, and its newer
    /// connection is the one to use instead of spending an already-used refresh token.
    fn exchange_refresh(&self, profile: &str, seen_token: Option<&str>) -> Result<Connection, String> {
        self.link.catch_up_now();
        let refresh = Self::refresh_lock(profile);
        let _guard = refresh.lock().unwrap_or_else(|e| e.into_inner());
        let conn = read_connection(&self.link, profile)?;
        if conn.token.trim().is_empty() {
            return Err("Trakt isn't connected.".into());
        }
        if let Some(seen) = seen_token {
            if conn.token != seen {
                return Ok(conn);
            }
        }
        if !self.may_refresh(profile) {
            return Err("Another device is syncing Trakt.".into());
        }
        if conn.refresh.trim().is_empty() {
            return Err("Trakt needs signing in again.".into());
        }
        let body = json!({
            "client_id": self.client_id.clone(),
            "refresh_token": conn.refresh.clone(),
            "grant_type": "refresh_token",
            "redirect_uri": redirect_uri(),
        });
        let answer = self.auth_call(profile, "POST", "/oauth/token", Some(&body))?;
        if answer.status == 400 || answer.status == 401 {
            // Another device may have rotated the grant while our request was on its way.
            self.link.catch_up_now();
            let current = read_connection(&self.link, profile)?;
            if !current.token.trim().is_empty() && current.token != conn.token {
                return Ok(current);
            }
            return Err("Trakt needs signing in again.".into());
        }
        if !(200..300).contains(&answer.status) {
            return Err(format!("Trakt couldn't refresh the sign-in (HTTP {}).", answer.status));
        }
        let fresh = token_connection(&answer.body, &conn.user, now_ms())?;
        self.link.catch_up_now();
        let current = read_connection(&self.link, profile)?;
        if current.token != conn.token {
            return Ok(current);
        }
        self.write_connection(profile, &fresh)?;
        Ok(fresh)
    }

    fn token_for(&self, profile: &str) -> Result<Connection, String> {
        let conn = read_connection(&self.link, profile)?;
        if conn.token.trim().is_empty() {
            return Err("Trakt isn't connected.".into());
        }
        let due = conn.expires_at > 0 && now_ms().saturating_add(REFRESH_MARGIN_MS) >= conn.expires_at;
        if due && !conn.refresh.trim().is_empty() && self.may_refresh(profile) {
            return self.exchange_refresh(profile, Some(&conn.token));
        }
        Ok(conn)
    }

    /// An authenticated API call; on a 401, refresh once and try again with the new access token.
    fn api_json(&self, profile: &str, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Value), String> {
        let first = self.token_for(profile)?;
        let mut answer = self.api_call(profile, method, path, Some(&first.token), body)?;
        if answer.status == 401 {
            let fresh = self.exchange_refresh(profile, Some(&first.token))?;
            answer = self.api_call(profile, method, path, Some(&fresh.token), body)?;
        }
        Ok((answer.status, answer.body))
    }

    pub(crate) fn refresh(&self, profile: &str) -> Result<Connection, String> {
        self.exchange_refresh(profile, None)
    }

    /// `GET /sync/playback`: paused films and episodes with their progress, for resume positions.
    pub(crate) fn playback_positions(&self, profile: &str) -> Result<Vec<(Play, f64)>, String> {
        let (status, body) = self.api_json(profile, "GET", "/sync/playback", None)?;
        if status != 200 {
            return Err(self.status_error(status));
        }
        if !body.is_array() {
            return Err("Trakt returned an unexpected response.".into());
        }
        Ok(parse_playback(body))
    }

    /// `POST /oauth/device/code`; stores the pending flow for this profile and returns what the UI may show.
    pub(crate) fn device_start(&self, profile: &str) -> Result<Value, String> {
        if self.client_id.trim().is_empty() {
            return Err("Trakt isn't set up in this build.".into());
        }
        let body = json!({ "client_id": self.client_id.clone() });
        let answer = self.auth_call(profile, "POST", "/oauth/device/code", Some(&body))?;
        if !(200..300).contains(&answer.status) {
            return Err(format!("Trakt couldn't start sign-in (HTTP {}).", answer.status));
        }
        let text = |key: &str| answer.body.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let Some(device_code) = text("device_code") else { return Err("Trakt returned an unexpected sign-in answer.".into()) };
        let Some(user_code) = text("user_code") else { return Err("Trakt returned an unexpected sign-in answer.".into()) };
        let Some(url) = text("verification_url") else { return Err("Trakt returned an unexpected sign-in answer.".into()) };
        let expires_in = answer.body["expires_in"].as_i64().filter(|n| *n > 0 && *n <= 86_400)
            .ok_or_else(|| "Trakt returned an unexpected sign-in lifetime.".to_string())?;
        let interval = answer.body["interval"].as_i64().filter(|n| *n > 0 && *n <= 3600)
            .ok_or_else(|| "Trakt returned an unexpected polling interval.".to_string())?;
        let now = now_ms();
        let expires_at = now.saturating_add(expires_in.saturating_mul(1000));
        let interval_ms = interval.saturating_mul(1000);
        let pending = Pending {
            device_code,
            user_code: user_code.clone(),
            interval_ms,
            expires_at,
            next_poll: now.saturating_add(interval_ms),
            in_flight: false,
            api: self.api.clone(),
            auth: self.auth.clone(),
            client_id: self.client_id.clone(),
        };
        devices().lock().unwrap_or_else(|e| e.into_inner()).insert(profile.to_string(), pending);
        Ok(json!({ "code": user_code, "url": url, "interval": interval, "expiresAt": expires_at }))
    }

    /// Poll once for the pending device code, never before its interval and never at or after its expiry. A 200 saves
    /// the connection and returns state "connected"; an unapproved code returns state "pending" and waits one interval.
    pub(crate) fn device_poll(&self, profile: &str) -> Result<Value, String> {
        let now = now_ms();
        let pending = {
            let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(p) = map.get(profile).cloned() else { return Err("No Trakt sign-in is waiting.".to_string()) };
            if now >= p.expires_at {
                if map.get(profile).is_some_and(|q| q.device_code == p.device_code) {
                    map.remove(profile);
                }
                return Err("That Trakt code has expired; start again.".into());
            }
            if p.in_flight || now < p.next_poll {
                return Ok(json!({ "state": "pending", "code": p.user_code }));
            }
            // Reserve the poll until it finishes: even when the exchange and the settings lookup together outlast one
            // interval, a second poll must not reach /oauth/device/token again and see the code as already used.
            if let Some(q) = map.get_mut(profile).filter(|q| q.device_code == p.device_code) {
                q.next_poll = now.saturating_add(q.interval_ms);
                q.in_flight = true;
            }
            p
        };
        let client = Trakt {
            link: self.link.clone(),
            api: pending.api.clone(),
            auth: pending.auth.clone(),
            client_id: pending.client_id.clone(),
        };
        let body = json!({ "code": pending.device_code.clone(), "client_id": pending.client_id.clone() });
        let answer = match client.auth_call(profile, "POST", "/oauth/device/token", Some(&body)) {
            Ok(answer) => answer,
            Err(e) => {
                poll_finished(profile, &pending.device_code);
                return Err(e);
            }
        };
        let same_pending = |map: &HashMap<String, Pending>| map.get(profile).is_some_and(|p| p.device_code == pending.device_code);
        match answer.status {
            200 => {
                let token = match token_connection(&answer.body, "", now) {
                    Ok(token) => token,
                    Err(e) => {
                        poll_finished(profile, &pending.device_code);
                        return Err(e);
                    }
                };
                if !same_pending(&devices().lock().unwrap_or_else(|e| e.into_inner())) {
                    return Err("That Trakt sign-in was cancelled.".into());
                }
                let user = match client.api_call(profile, "GET", "/users/settings", Some(&token.token), None) {
                    Ok(answer) if answer.status == 200 => answer.body["user"]["username"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_default(),
                    _ => String::new(),
                };
                let conn = Connection { user, ..token };
                if !same_pending(&devices().lock().unwrap_or_else(|e| e.into_inner())) {
                    return Err("That Trakt sign-in was cancelled.".into());
                }
                if let Err(e) = client.write_connection(profile, &conn) {
                    poll_finished(profile, &pending.device_code);
                    return Err(e);
                }
                super::state::invalidate(self.link.as_ref(), Service::Trakt, profile);
                let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
                if same_pending(&map) {
                    map.remove(profile);
                }
                Ok(json!({ "state": "connected", "user": conn.user }))
            }
            400 => {
                let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(p) = map.get_mut(profile).filter(|p| p.device_code == pending.device_code) {
                    p.next_poll = now_ms().saturating_add(p.interval_ms);
                    p.in_flight = false;
                }
                Ok(json!({ "state": "pending", "code": pending.user_code }))
            }
            404 | 409 | 410 => {
                let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
                if map.get(profile).is_some_and(|p| p.device_code == pending.device_code) {
                    map.remove(profile);
                }
                Err("That Trakt code is no longer valid; start again.".into())
            }
            418 => {
                let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
                if map.get(profile).is_some_and(|p| p.device_code == pending.device_code) {
                    map.remove(profile);
                }
                Err("Trakt sign-in was refused.".into())
            }
            _ => {
                poll_finished(profile, &pending.device_code);
                Err(client.status_error(answer.status))
            }
        }
    }

    /// Trakt's episode id for one show episode, looked up at the service once and then remembered.
    fn episode_trakt_id(&self, profile: &str, tmdb: i64, season: i32, episode: i32) -> Result<i64, String> {
        let key = format!("{}|{tmdb}|{season}|{episode}", self.api);
        if let Some(id) = episode_ids().lock().unwrap_or_else(|e| e.into_inner()).get(&key).copied() {
            return Ok(id);
        }
        let (status, found) = self.api_json(profile, "GET", &format!("/search/tmdb/{tmdb}?type=show"), None)?;
        if status != 200 {
            return Err(self.status_error(status));
        }
        let show_trakt = found
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|hit| hit["show"]["ids"]["trakt"].as_i64().filter(|id| *id > 0))
            .ok_or_else(|| "Trakt didn't recognize that show.".to_string())?;
        let (status, info) = self.api_json(profile, "GET", &format!("/shows/{show_trakt}/seasons/{season}/episodes/{episode}"), None)?;
        if status != 200 {
            return Err(self.status_error(status));
        }
        let Some(id) = info["ids"]["trakt"].as_i64().filter(|id| *id > 0) else {
            return Err("Trakt didn't recognize that episode.".into());
        };
        let mut ids = episode_ids().lock().unwrap_or_else(|e| e.into_inner());
        if ids.len() >= EPISODE_IDS_MOST { ids.clear(); }
        ids.insert(key, id);
        Ok(id)
    }

    /// Send start, pause or stop to Trakt's scrobble route. Stop at 80% or more makes Trakt record the watch; 1–79%
    /// pauses. A 409 is Trakt saying the same item was just scrobbled, which is an acceptance for our history sync.
    pub(crate) fn scrobble_action(&self, profile: &str, action: &str, play: &Play, progress: f64) -> Result<(), String> {
        let path = match action {
            "start" | "pause" | "stop" => format!("/scrobble/{action}"),
            _ => return Err("unknown Trakt scrobble action".into()),
        };
        if play.tmdb <= 0 {
            return Err("that title has no TMDB id for Trakt".into());
        }
        if !progress.is_finite() {
            return Err("invalid playback progress".into());
        }
        let progress = progress.clamp(0.0, 100.0);
        let body = if play.show {
            let (Some(season), Some(episode)) = (play.season, play.episode) else {
                return Err("that episode has no season or episode number".into());
            };
            if season < 0 || episode <= 0 {
                return Err("that episode has no season or episode number".into());
            }
            let episode_trakt = self.episode_trakt_id(profile, play.tmdb, season, episode)?;
            json!({ "episode": { "ids": { "trakt": episode_trakt } }, "progress": progress })
        } else {
            json!({ "movie": { "ids": { "tmdb": play.tmdb } }, "progress": progress })
        };
        let (status, _) = self.api_json(profile, "POST", &path, Some(&body))?;
        match status {
            200..=299 | 409 | 422 => Ok(()),
            _ => Err(self.status_error(status)),
        }
    }
}

/// The submitted plays Trakt put in `not_found`; an unreadable entry rejects the whole batch so none is lost.
fn trakt_rejected(body: &Value, plays: &[Play]) -> Vec<Play> {
    let Some(nf) = body.get("not_found") else { return Vec::new(); };
    if nf.is_null() { return Vec::new(); }
    let Some(obj) = nf.as_object() else { return plays.to_vec(); };
    let mut movies = BTreeSet::new();
    for item in obj.get("movies").and_then(Value::as_array).into_iter().flatten() {
        let id = item["movie"]["ids"]["tmdb"].as_i64().or_else(|| item["ids"]["tmdb"].as_i64());
        match id {
            Some(id) if id > 0 => { movies.insert(id); }
            _ => return plays.to_vec(),
        }
    }
    let mut whole_shows = BTreeSet::new();
    let mut whole_seasons: BTreeSet<(i64, i32)> = BTreeSet::new();
    let mut episodes: BTreeSet<(i64, i32, i32)> = BTreeSet::new();
    for item in obj.get("shows").and_then(Value::as_array).into_iter().flatten() {
        let id = item["show"]["ids"]["tmdb"].as_i64().or_else(|| item["ids"]["tmdb"].as_i64());
        let Some(id) = id.filter(|id| *id > 0) else { return plays.to_vec(); };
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
    for item in obj.get("seasons").and_then(Value::as_array).into_iter().flatten() {
        let show = item["show"]["ids"]["tmdb"].as_i64().or_else(|| item["ids"]["tmdb"].as_i64());
        let season = item["number"].as_i64().or_else(|| item["season"].as_i64()).and_then(|n| i32::try_from(n).ok());
        match (show, season) {
            (Some(id), Some(s)) if id > 0 => { whole_seasons.insert((id, s)); }
            _ => return plays.to_vec(),
        }
    }
    for item in obj.get("episodes").and_then(Value::as_array).into_iter().flatten() {
        let show = item["show"]["ids"]["tmdb"].as_i64().or_else(|| item["ids"]["tmdb"].as_i64());
        let season = item["season"].as_i64().and_then(|n| i32::try_from(n).ok());
        let episode = item["number"].as_i64().and_then(|n| i32::try_from(n).ok());
        match (show, season, episode) {
            (Some(id), Some(s), Some(e)) if id > 0 => { episodes.insert((id, s, e)); }
            _ => return plays.to_vec(),
        }
    }
    plays.iter().filter(|p| {
        if p.show {
            whole_shows.contains(&p.tmdb)
                || p.season.is_some_and(|s| whole_seasons.contains(&(p.tmdb, s)))
                || p.season.zip(p.episode).is_some_and(|(s, e)| episodes.contains(&(p.tmdb, s, e)))
        } else {
            movies.contains(&p.tmdb)
        }
    }).cloned().collect()
}

impl HistoryService for Trakt {
    fn pull(&self, profile: &str, cursor: Option<&Value>) -> Result<Pull, String> {
        let (status, activities) = self.api_json(profile, "GET", "/sync/last_activities", None)?;
        if status != 200 {
            return Err(self.status_error(status));
        }
        if !activities.is_object() {
            return Err("Trakt returned an unexpected response.".into());
        }
        let marker = json!({
            "movies": activities["movies"]["watched_at"].clone(),
            "episodes": activities["episodes"]["watched_at"].clone(),
        });
        if cursor == Some(&marker) {
            return Ok(Pull { plays: Vec::new(), cursor: Some(marker) });
        }
        let mut plays = Vec::new();
        for kind in ["movies", "shows"] {
            let (status, body) = self.api_json(profile, "GET", &format!("/sync/watched/{kind}"), None)?;
            if status != 200 {
                return Err(self.status_error(status));
            }
            if !body.is_array() {
                return Err("Trakt returned an unexpected response.".into());
            }
            plays.extend(parse_watched(body));
        }
        Ok(Pull { plays, cursor: Some(marker) })
    }

    fn push(&self, profile: &str, plays: &[Play]) -> Result<Ack, String> {
        if plays.is_empty() {
            return Ok(Ack::default());
        }
        let body = history_body(plays);
        let (status, value) = self.api_json(profile, "POST", "/sync/history", Some(&body))?;
        match status {
            200..=299 => {
                if !value.is_object() || (value.get("added").is_none() && value.get("not_found").is_none()) {
                    return Err("Trakt returned an unexpected response.".into());
                }
                Ok(Ack { cursor: None, rejected: trakt_rejected(&value, plays) })
            }
            409 => Ok(Ack::default()),
            _ => Err(self.status_error(status)),
        }
    }

    fn remove(&self, profile: &str, plays: &[Play]) -> Result<Ack, String> {
        if plays.is_empty() {
            return Ok(Ack::default());
        }
        let body = history_body(plays);
        let (status, _) = self.api_json(profile, "POST", "/sync/history/remove", Some(&body))?;
        match status {
            200..=299 | 404 | 409 => Ok(Ack::default()),
            _ => Err(self.status_error(status)),
        }
    }
}

/// Disconnect Trakt under its refresh lock so a token exchange cannot save the connection back afterwards.
pub(crate) fn disconnect(link: &Arc<Link>, profile: &str) -> Result<(), String> {
    let refresh = Trakt::refresh_lock(profile);
    let _guard = refresh.lock().unwrap_or_else(|e| e.into_inner());
    super::state::disconnect(&super::state::LinkStore::from_link(link.clone()), Service::Trakt, profile)
}

/// Register the Trakt opener with the history sync worker; the profile's connection must already exist.
pub(crate) fn open(core: &Arc<Core>, profile: &str) -> Option<Box<dyn HistoryService>> {
    let conn = read_connection(&core.link, profile).ok()?;
    if conn.token.trim().is_empty() {
        return None;
    }
    let client_id = env_client_id()?;
    Some(Box::new(Trakt { link: core.link.clone(), api: API.to_string(), auth: AUTH.to_string(), client_id }))
}

pub(crate) fn device_start(core: &Arc<Core>, profile: &str) -> Result<Value, String> {
    Trakt::configured(core)?.device_start(profile)
}

pub(crate) fn device_poll(core: &Arc<Core>, profile: &str) -> Result<Value, String> {
    let client = Trakt { link: core.link.clone(), api: API.to_string(), auth: AUTH.to_string(), client_id: env_client_id().unwrap_or_default() };
    client.device_poll(profile)
}

pub(crate) fn refresh(core: &Arc<Core>, profile: &str) -> Result<Connection, String> {
    Trakt::configured(core)?.refresh(profile)
}

pub(crate) fn scrobble(core: &Arc<Core>, profile: &str, action: &str, play: &Play, progress: f64) -> Result<(), String> {
    Trakt::configured(core)?.scrobble_action(profile, action, play, progress)
}

/// The user code of a pending sign-in for status reads, or None when there is none or it has expired.
pub(crate) fn pending_code(profile: &str) -> Option<String> {
    let now = now_ms();
    let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
    if map.get(profile).is_some_and(|p| now >= p.expires_at) {
        map.remove(profile);
    }
    map.get(profile).map(|p| p.user_code.clone())
}

pub(crate) fn cancel(profile: &str) {
    devices().lock().unwrap_or_else(|e| e.into_inner()).remove(profile);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use jasktv_engine::records;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const ACCOUNT_KEY: jasktv_engine::crypto::AccountKey = [7u8; 32];

    struct Clock;
    impl Drop for Clock {
        fn drop(&mut self) {
            TEST_NOW.with(|c| c.set(None));
        }
    }
    fn clock(ms: i64) -> Clock {
        TEST_NOW.with(|c| c.set(Some(ms)));
        Clock
    }

    #[derive(Clone)]
    struct Seen {
        method: String,
        path: String,
        headers: HashMap<String, String>,
        body: Value,
    }

    struct Fake {
        base: String,
        seen: Arc<Mutex<Vec<Seen>>>,
        stop: Arc<AtomicBool>,
        server: Arc<tiny_http::Server>,
        thread: Option<std::thread::JoinHandle<()>>,
        workers: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
    }

    impl Fake {
        fn start(handler: impl Fn(&str, &str, &Value, &HashMap<String, String>) -> (u16, Value, Vec<(String, String)>) + Send + Sync + 'static) -> Self {
            let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
            let base = format!("http://{}", server.server_addr());
            let seen = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let workers = Arc::new(Mutex::new(Vec::new()));
            let handler = Arc::new(handler);
            let (srv, log, running, slots) = (server.clone(), seen.clone(), stop.clone(), workers.clone());
            let thread = std::thread::spawn(move || {
                while !running.load(Ordering::SeqCst) {
                    let Ok(Some(mut request)) = srv.recv_timeout(Duration::from_millis(20)) else { continue };
                    let (handler, log) = (handler.clone(), log.clone());
                    // One thread per request so a poll waiting on /users/settings doesn't hold up a concurrent call.
                    let worker = std::thread::spawn(move || {
                        let method = request.method().as_str().to_string();
                        let path = request.url().split('?').next().unwrap_or("").to_string();
                        let headers: HashMap<String, String> = request
                            .headers()
                            .iter()
                            .map(|h| (h.field.as_str().as_str().to_ascii_lowercase(), h.value.as_str().to_string()))
                            .collect();
                        let mut text = String::new();
                        let _ = request.as_reader().read_to_string(&mut text);
                        let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
                        log.lock().unwrap().push(Seen { method: method.clone(), path: path.clone(), headers: headers.clone(), body: body.clone() });
                        let (status, value, extra) = handler(&method, &path, &body, &headers);
                        let mut reply = tiny_http::Response::from_string(value.to_string())
                            .with_status_code(status)
                            .with_header(tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap());
                        for (name, value) in extra {
                            reply = reply.with_header(tiny_http::Header::from_bytes(name.into_bytes(), value.into_bytes()).unwrap());
                        }
                        let _ = request.respond(reply);
                    });
                    slots.lock().unwrap().push(worker);
                }
            });
            Fake { base, seen, stop, server, thread: Some(thread), workers }
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.unblock();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            for worker in self.workers.lock().unwrap().drain(..) {
                let _ = worker.join();
            }
        }
    }

    fn folder(name: &str) -> (Arc<Link>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("jasktv-trakt-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (Link::load(dir.join("state.json"), "", 7000, "full", vec![]), dir)
    }

    fn client(base: &str, link: Arc<Link>) -> Trakt {
        Trakt { link, api: base.to_string(), auth: base.to_string(), client_id: "cid".into() }
    }

    fn connect(link: &Link, profile: &str, token: &str, refresh: &str, expires_at: i64) {
        link.put_record("st", &Service::Trakt.connection_key(profile), json!({ "token": token, "refresh": refresh, "expiresAt": expires_at, "user": "sam" })).unwrap();
    }

    fn stored(link: &Link, profile: &str) -> Connection {
        let value = link.synced(|s| s.settings.get(&Service::Trakt.connection_key(profile)).cloned()).unwrap();
        serde_json::from_value(value).unwrap()
    }

    fn film(tmdb: i64, at_ms: i64) -> Play {
        Play { tmdb, show: false, season: None, episode: None, at_ms }
    }

    fn episode(tmdb: i64, season: i32, episode: i32, at_ms: i64) -> Play {
        Play { tmdb, show: true, season: Some(season), episode: Some(episode), at_ms }
    }

    #[test]
    fn watched_fixture_parses_movies_and_nested_episodes() {
        let fixture = json!([
            {
                "plays": 2,
                "last_watched_at": "2024-10-11T17:00:54.000Z",
                "movie": { "title": "Guardians of the Galaxy", "year": 2014, "ids": { "trakt": 28, "slug": "guardians-of-the-galaxy-2014", "imdb": "tt2015381", "tmdb": 118340 } }
            },
            {
                "plays": 4,
                "last_watched_at": "2026-12-30T10:00:00.000Z",
                "show": { "title": "Breaking Bad", "year": 2008, "ids": { "trakt": 1388, "slug": "breaking-bad", "imdb": "tt0903747", "tmdb": 1396 } },
                "seasons": [
                    { "number": 1, "plays": 2, "last_watched_at": "2026-12-30T10:00:00.000Z", "episodes": [
                        { "number": 1, "plays": 1, "last_watched_at": "2026-12-30T10:00:00.000Z" },
                        { "number": 2, "plays": 1, "last_watched_at": "2026-01-02T03:04:05.250Z" }
                    ] }
                ]
            },
            { "plays": 1, "last_watched_at": "2026-12-30T10:00:00.000Z", "movie": { "title": "No id", "year": 2020, "ids": {} } },
            { "plays": 0, "last_watched_at": "2026-12-30T10:00:00.000Z", "movie": { "ids": { "tmdb": 9 } } },
            { "plays": 1, "last_watched_at": "not a date", "movie": { "ids": { "tmdb": 10 } } }
        ]);
        let got = parse_watched(fixture);
        assert_eq!(
            got,
            vec![
                film(118340, 1_728_666_054_000),
                episode(1396, 1, 1, 1_798_624_800_000),
                episode(1396, 1, 2, 1_767_323_045_250),
            ]
        );
    }

    #[test]
    fn history_fixture_groups_shows_and_episodes_with_their_watched_at() {
        let body = history_body(&[
            film(42, 1_798_624_800_000),
            episode(1396, 1, 2, 1_767_323_045_250),
            episode(1396, 1, 1, 1_798_624_800_000),
            episode(1396, 1, 2, 1_767_323_045_250),
            film(42, 1_798_624_800_000),
            episode(1396, 1, 0, 1_798_624_800_000),
            film(0, 1_798_624_800_000),
        ]);
        assert_eq!(
            body,
            json!({
                "movies": [{ "ids": { "tmdb": 42 }, "watched_at": "2026-12-30T10:00:00.000Z" }],
                "shows": [{
                    "ids": { "tmdb": 1396 },
                    "seasons": [{
                        "number": 1,
                        "episodes": [
                            { "number": 1, "watched_at": "2026-12-30T10:00:00.000Z" },
                            { "number": 2, "watched_at": "2026-01-02T03:04:05.250Z" }
                        ]
                    }]
                }]
            })
        );
    }

    #[test]
    fn playback_fixture_parses_paused_progress_and_skips_nonsense() {
        let fixture = json!([
            {
                "progress": 42.5,
                "paused_at": "2024-10-11T17:00:54.000Z",
                "id": 13,
                "type": "movie",
                "movie": { "title": "Dune", "year": 2021, "ids": { "trakt": 1, "slug": "dune-2021", "imdb": "tt1160419", "tmdb": 438631 } }
            },
            {
                "progress": 12.0,
                "paused_at": "2026-01-02T03:04:05.250Z",
                "id": 14,
                "type": "episode",
                "episode": { "season": 1, "number": 2, "title": "Cat's in the Bag...", "ids": { "trakt": 16, "tmdb": 62086 } },
                "show": { "title": "Breaking Bad", "year": 2008, "ids": { "trakt": 1388, "slug": "breaking-bad", "imdb": "tt0903747", "tmdb": 1396 } }
            },
            { "progress": 0, "paused_at": "2026-01-02T03:04:05.250Z", "movie": { "ids": { "tmdb": 1 } } },
            { "progress": 150, "paused_at": "2026-01-02T03:04:05.250Z", "movie": { "ids": { "tmdb": 1 } } }
        ]);
        let fake = Fake::start(move |method, path, _, _| match (method, path) {
            ("GET", "/sync/playback") => (200, fixture.clone(), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let (link, dir) = folder("playback");
        connect(&link, "main", "a1", "", now_ms() + 86_400_000);
        let trakt = client(&fake.base, link.clone());
        assert_eq!(
            trakt.playback_positions("main").unwrap(),
            vec![(film(438631, 1_728_666_054_000), 42.5), (episode(1396, 1, 2, 1_767_323_045_250), 12.0)]
        );
        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].headers.get("authorization").map(String::as_str), Some("Bearer a1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pull_parses_both_watched_fixtures_and_skips_an_unchanged_activity_marker() {
        let movies = json!([{
            "plays": 1, "last_watched_at": "2024-10-11T17:00:54.000Z",
            "movie": { "title": "Guardians of the Galaxy", "year": 2014, "ids": { "trakt": 28, "tmdb": 118340 } }
        }]);
        let shows = json!([{
            "plays": 1, "last_watched_at": "2026-01-02T03:04:05.250Z",
            "show": { "title": "Breaking Bad", "year": 2008, "ids": { "trakt": 1388, "tmdb": 1396 } },
            "seasons": [{ "number": 1, "episodes": [{ "number": 2, "plays": 1, "last_watched_at": "2026-01-02T03:04:05.250Z" }] }]
        }]);
        let fake = Fake::start(move |method, path, _, _| match (method, path) {
            ("GET", "/sync/last_activities") => (200, json!({ "movies": { "watched_at": "2026-01-01T00:00:00.000Z" }, "episodes": { "watched_at": "2026-01-01T00:00:00.000Z" } }), vec![]),
            ("GET", "/sync/watched/movies") => (200, movies.clone(), vec![]),
            ("GET", "/sync/watched/shows") => (200, shows.clone(), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let (link, dir) = folder("pull");
        connect(&link, "main", "a1", "", now_ms() + 86_400_000);
        let trakt = client(&fake.base, link.clone());
        let first = trakt.pull("main", None).unwrap();
        assert_eq!(first.plays, vec![film(118340, 1_728_666_054_000), episode(1396, 1, 2, 1_767_323_045_250)]);
        assert!(first.cursor.is_some());
        let watched_count = |seen: &[Seen]| seen.iter().filter(|r| r.path.starts_with("/sync/watched/")).count();
        let seen = fake.seen();
        assert_eq!(watched_count(&seen), 2);
        let second = trakt.pull("main", first.cursor.as_ref()).unwrap();
        assert!(second.plays.is_empty(), "unchanged activities skip watching the watched endpoints again");
        assert_eq!(second.cursor, first.cursor);
        let seen = fake.seen();
        assert_eq!(watched_count(&seen), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_syncs_push_the_same_play_once_with_its_watched_at() {
        let fake = Fake::start(|method, path, _, _| match (method, path) {
            ("GET", "/sync/last_activities") => (200, json!({ "movies": { "watched_at": "2026-01-01T00:00:00.000Z" }, "episodes": { "watched_at": "2026-01-01T00:00:00.000Z" } }), vec![]),
            ("GET", "/sync/watched/movies") | ("GET", "/sync/watched/shows") => (200, json!([]), vec![]),
            ("POST", "/sync/history") => (201, json!({ "added": { "movies": 1, "episodes": 0 }, "updated": { "movies": 0, "episodes": 0 }, "not_found": { "movies": [], "episodes": [] } }), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let (link, dir) = folder("two-syncs");
        connect(&link, "main", "a1", "", now_ms() + 86_400_000);
        link.put_positions(vec![("main|movie|tmdb|42".into(), json!({ "p": 1, "d": 1, "t": 1_798_624_800_000i64 }))], |_| {});
        let base = fake.base.clone();
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("matcher.db"), link.clone(), provider.clone(), false).unwrap();
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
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
            link: link.clone(),
            provider,
            matcher,
            services,
            lan,
            tv: Default::default(),
            images: Arc::new(crate::images::Images::new(dir.join("images"), 1 << 20)),
            meta: Arc::new(crate::meta::Meta::new(dir.join("meta"))),
            anime: crate::anime::Anime::nobody(&dir.join("anime")),
            library: None,
            media: None,
            api: crate::api::Api::new(dir.join("api")),
        });
        let store = super::super::state::LinkStore::new(&core);
        let trakt = client(&base, link.clone());
        super::super::state::sync_job(&store, Service::Trakt, "main", &trakt).unwrap();
        super::super::state::sync_job(&store, Service::Trakt, "main", &trakt).unwrap();
        let pushes: Vec<Seen> = fake.seen().into_iter().filter(|r| r.method == "POST" && r.path == "/sync/history").collect();
        assert_eq!(pushes.len(), 1, "the second sync has the sent mark and must not push again");
        assert_eq!(
            pushes[0].body,
            json!({ "movies": [{ "ids": { "tmdb": 42 }, "watched_at": "2026-12-30T10:00:00.000Z" }], "shows": [] })
        );
        assert_eq!(pushes[0].headers.get("authorization").map(String::as_str), Some("Bearer a1"));
        assert_eq!(pushes[0].headers.get("trakt-api-key").map(String::as_str), Some("cid"));
        assert_eq!(pushes[0].headers.get("trakt-api-version").map(String::as_str), Some("2"));
        let sent_key = format!("{}Sent:main:{}", Service::Trakt.name(), film(42, 1_798_624_800_000).key());
        let sent = link.synced(|s| s.settings.get(&sent_key).cloned());
        assert_eq!(sent, Some(json!(true)), "the acked play is marked sent in its own st record");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_409_is_acknowledged_for_history_and_duplicate_scrobbles() {
        let fake = Fake::start(|method, path, _, _| match (method, path) {
            ("POST", "/sync/history") => (409, json!({ "watched_at": "2026-12-30T10:00:00.000Z", "expires_at": "2026-12-30T10:10:00.000Z" }), vec![]),
            ("POST", "/scrobble/stop") => (409, json!({ "watched_at": "2026-12-30T10:00:00.000Z", "expires_at": "2026-12-30T10:10:00.000Z" }), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let (link, dir) = folder("409");
        connect(&link, "main", "a1", "", now_ms() + 86_400_000);
        let trakt = client(&fake.base, link.clone());
        assert_eq!(trakt.push("main", &[film(42, 1_798_624_800_000)]), Ok(Ack::default()));
        assert_eq!(trakt.scrobble_action("main", "stop", &film(42, 1_798_624_800_000), 85.0), Ok(()));
        let seen = fake.seen();
        let history = seen.iter().find(|r| r.path == "/sync/history").unwrap();
        let scrobble = seen.iter().find(|r| r.path == "/scrobble/stop").unwrap();
        assert_eq!(history.body["movies"][0]["watched_at"], json!("2026-12-30T10:00:00.000Z"));
        assert_eq!(scrobble.body, json!({ "movie": { "ids": { "tmdb": 42 } }, "progress": 85.0 }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refreshing_replaces_both_single_use_tokens_and_an_expired_pull_uses_the_new_one() {
        let fake = Fake::start(|method, path, body, _| match (method, path) {
            ("POST", "/oauth/token") => match body["refresh_token"].as_str() {
                Some("r1") => (200, json!({ "access_token": "a2", "token_type": "bearer", "expires_in": 604800, "refresh_token": "r2", "scope": "public", "created_at": 1 }), vec![]),
                Some("r2") => (200, json!({ "access_token": "a3", "token_type": "bearer", "expires_in": 604800, "refresh_token": "r3", "scope": "public", "created_at": 2 }), vec![]),
                _ => (400, json!({ "error": "invalid_grant", "error_description": "session not found" }), vec![]),
            },
            ("GET", "/sync/last_activities") if body.is_null() => (200, json!({ "movies": { "watched_at": "2026-01-01T00:00:00.000Z" }, "episodes": { "watched_at": "2026-01-01T00:00:00.000Z" } }), vec![]),
            ("GET", "/sync/watched/movies") | ("GET", "/sync/watched/shows") => (200, json!([]), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _clock = clock(1_800_000_000_000);
        let (link, dir) = folder("refresh");
        connect(&link, "main", "a1", "r1", 1_800_000_000_000 + 30_000);
        let trakt = client(&fake.base, link.clone());
        let got = trakt.pull("main", None).unwrap();
        assert!(got.plays.is_empty());
        let first = stored(&link, "main");
        assert_eq!((first.token.as_str(), first.refresh.as_str(), first.user.as_str()), ("a2", "r2", "sam"));
        assert_eq!(first.expires_at, 1_800_000_000_000 + 604_800_000);
        let refreshed = trakt.refresh("main").unwrap();
        assert_eq!((refreshed.token.as_str(), refreshed.refresh.as_str()), ("a3", "r3"));
        let second = stored(&link, "main");
        assert_eq!((second.token.as_str(), second.refresh.as_str()), ("a3", "r3"), "the old refresh token must not remain");
        let calls: Vec<Seen> = fake.seen().into_iter().filter(|r| r.path == "/oauth/token").collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].body["grant_type"], json!("refresh_token"));
        assert_eq!(calls[0].body["refresh_token"], json!("r1"));
        assert_eq!(calls[0].body["client_id"], json!("cid"));
        assert!(calls[0].body["redirect_uri"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(calls[1].body["refresh_token"], json!("r2"), "the second refresh uses the rotated token");
        let watched = fake.seen().into_iter().find(|r| r.path == "/sync/last_activities").unwrap();
        assert_eq!(watched.headers.get("authorization").map(String::as_str), Some("Bearer a2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn polling_stops_at_the_device_code_expiry_and_never_before_its_interval() {
        let fake = Fake::start(|method, path, _, _| match (method, path) {
            ("POST", "/oauth/device/code") => (200, json!({ "device_code": "d1", "user_code": "ABCD1234", "verification_url": "https://auth.trakt.tv/activate", "expires_in": 5, "interval": 2 }), vec![]),
            ("POST", "/oauth/device/token") => (200, json!({ "access_token": "a1", "token_type": "bearer", "expires_in": 604800, "refresh_token": "r1", "scope": "public", "created_at": 1 }), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _clock = clock(1_800_000_000_000);
        let (link, dir) = folder("poll-expiry");
        let trakt = client(&fake.base, link.clone());
        let started = trakt.device_start("expiry").unwrap();
        assert_eq!(started["code"], json!("ABCD1234"));
        assert_eq!(started["url"], json!("https://auth.trakt.tv/activate"));
        assert!(started.get("device_code").is_none(), "the device code stays local");
        assert_eq!(pending_code("expiry").as_deref(), Some("ABCD1234"));
        // Still inside the returned interval, then at expiry: neither poll reaches Trakt.
        TEST_NOW.with(|c| c.set(Some(1_800_000_000_000 + 1_999)));
        assert_eq!(trakt.device_poll("expiry").unwrap()["state"], json!("pending"));
        TEST_NOW.with(|c| c.set(Some(1_800_000_005_000)));
        assert_eq!(trakt.device_poll("expiry").unwrap_err(), "That Trakt code has expired; start again.");
        assert!(pending_code("expiry").is_none());
        assert!(fake.seen().iter().all(|r| r.path != "/oauth/device/token"), "no poll at or after expiry or before the interval");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_device_poll_waits_for_approval_then_saves_the_connection_and_user() {
        let fake = Fake::start(|method, path, body, _| match (method, path) {
            ("POST", "/oauth/device/code") => (200, json!({ "device_code": "d1", "user_code": "WXYZ5678", "verification_url": "https://auth.trakt.tv/activate", "expires_in": 600, "interval": 2 }), vec![]),
            ("POST", "/oauth/device/token") if body["code"] == json!("d1") => (200, json!({ "access_token": "a1", "token_type": "bearer", "expires_in": 604800, "refresh_token": "r1", "scope": "public", "created_at": 10 }), vec![]),
            ("GET", "/users/settings") => (200, json!({ "user": { "username": "sam", "private": false } }), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _clock = clock(1_800_000_000_000);
        let (link, dir) = folder("poll-flow");
        let trakt = client(&fake.base, link.clone());
        trakt.device_start("flow").unwrap();
        TEST_NOW.with(|c| c.set(Some(1_800_000_002_000)));
        let connected = trakt.device_poll("flow").unwrap();
        assert_eq!(connected, json!({ "state": "connected", "user": "sam" }));
        let conn = stored(&link, "flow");
        assert_eq!((conn.token.as_str(), conn.refresh.as_str(), conn.user.as_str()), ("a1", "r1", "sam"));
        assert_eq!(conn.expires_at, 1_800_000_002_000 + 604_800_000);
        assert_eq!(pending_code("flow"), None);
        assert!(trakt.device_poll("flow").is_err(), "the finished flow is gone");
        let seen = fake.seen();
        let start = seen.iter().find(|r| r.path == "/oauth/device/code").unwrap();
        assert_eq!(start.body["client_id"], json!("cid"));
        let poll = seen.iter().find(|r| r.path == "/oauth/device/token").unwrap();
        assert_eq!(poll.body, json!({ "code": "d1", "client_id": "cid" }));
        let settings = seen.iter().find(|r| r.path == "/users/settings").unwrap();
        assert_eq!(settings.headers.get("authorization").map(String::as_str), Some("Bearer a1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_device_poll_still_pending_waits_for_its_own_next_interval() {
        let fake = Fake::start(|method, path, _, _| match (method, path) {
            ("POST", "/oauth/device/code") => (200, json!({ "device_code": "d1", "user_code": "WAIT1234", "verification_url": "https://auth.trakt.tv/activate", "expires_in": 600, "interval": 2 }), vec![]),
            ("POST", "/oauth/device/token") => (400, json!({}), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _clock = clock(1_800_000_000_000);
        let (link, dir) = folder("poll-pending");
        let trakt = client(&fake.base, link.clone());
        trakt.device_start("pending").unwrap();
        TEST_NOW.with(|c| c.set(Some(1_800_000_002_000)));
        assert_eq!(trakt.device_poll("pending").unwrap()["state"], json!("pending"));
        assert_eq!(fake.seen().iter().filter(|r| r.path == "/oauth/device/token").count(), 1);
        TEST_NOW.with(|c| c.set(Some(1_800_000_003_000)));
        assert_eq!(trakt.device_poll("pending").unwrap()["state"], json!("pending"));
        assert_eq!(fake.seen().iter().filter(|r| r.path == "/oauth/device/token").count(), 1, "not polled again before the next interval");
        TEST_NOW.with(|c| c.set(Some(1_800_000_004_000)));
        assert_eq!(trakt.device_poll("pending").unwrap()["state"], json!("pending"));
        assert_eq!(fake.seen().iter().filter(|r| r.path == "/oauth/device/token").count(), 2);
        assert!(stored_opt(&link, "pending").is_none(), "a pending poll saves no connection");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrobbled_episodes_look_up_their_trakt_id_once() {
        let fake = Fake::start(|method, path, _, _| match (method, path) {
            ("GET", "/search/tmdb/1396") => (200, json!([{ "type": "show", "show": { "ids": { "trakt": 1388, "tmdb": 1396 } } }]), vec![]),
            ("GET", "/shows/1388/seasons/1/episodes/2") => (200, json!({ "ids": { "trakt": 16, "tmdb": 62086 } }), vec![]),
            ("GET", "/shows/1388/seasons/1/episodes/3") => (200, json!({ "ids": { "trakt": 17, "tmdb": 62087 } }), vec![]),
            ("POST", "/scrobble/start") | ("POST", "/scrobble/pause") | ("POST", "/scrobble/stop") => (201, json!({}), vec![]),
            _ => (404, json!({}), vec![]),
        });
        clear_episode_ids();
        let (link, dir) = folder("episode-ids");
        connect(&link, "main", "a1", "", now_ms() + 86_400_000);
        let trakt = client(&fake.base, link.clone());
        let ep = episode(1396, 1, 2, 1_798_624_800_000);
        for (action, progress) in [("start", 1.0), ("pause", 40.0), ("stop", 85.0)] {
            assert_eq!(trakt.scrobble_action("main", action, &ep, progress), Ok(()));
        }
        let seen = fake.seen();
        let lookups: Vec<&str> = seen.iter().filter(|r| r.method == "GET").map(|r| r.path.as_str()).collect();
        assert_eq!(lookups, ["/search/tmdb/1396", "/shows/1388/seasons/1/episodes/2"], "one lookup for start, pause and stop");
        let stops: Vec<_> = seen.iter().filter(|r| r.path == "/scrobble/stop").collect();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].body, json!({ "episode": { "ids": { "trakt": 16 } }, "progress": 85.0 }));

        // Another episode gets its own id instead of the remembered one.
        let other = episode(1396, 1, 3, 1_798_624_800_000);
        assert_eq!(trakt.scrobble_action("main", "start", &other, 1.0), Ok(()));
        let seen = fake.seen();
        assert_eq!(seen.iter().filter(|r| r.method == "GET").count(), 4, "another episode looks up its own Trakt id");
        let started: Vec<_> = seen.iter().filter(|r| r.path == "/scrobble/start").collect();
        assert_eq!(started[1].body, json!({ "episode": { "ids": { "trakt": 17 } }, "progress": 1.0 }));
        clear_episode_ids();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn stored_opt(link: &Link, profile: &str) -> Option<Connection> {
        link.synced(|s| s.settings.get(&Service::Trakt.connection_key(profile)).cloned()).and_then(|v| serde_json::from_value(v).ok())
    }

    fn wall_now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_millis()).ok()).unwrap_or(0)
    }

    /// A stamp later than anything this device writes now, standing for a record another device wrote.
    fn future_stamp() -> String {
        format!("{:013}-0000-elsewher", wall_now() + 60_000)
    }

    #[derive(Default)]
    struct AccountData {
        records: HashMap<String, (String, String, i64)>,
        seq: i64,
    }

    #[derive(Clone)]
    struct AccountFake {
        url: String,
        at: Arc<Mutex<AccountData>>,
    }

    impl AccountFake {
        fn start() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let at = Arc::new(Mutex::new(AccountData::default()));
            let shared = at.clone();
            std::thread::spawn(move || {
                use std::io::{BufRead, BufReader, Read, Write};
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let (mut lines, mut length) = (Vec::new(), 0);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() { break; }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") { length = v.trim().parse().unwrap_or(0); }
                        lines.push(line.trim().to_string());
                    }
                    let mut body = vec![0; length];
                    let _ = reader.read_exact(&mut body);
                    let mut a = shared.lock().unwrap();
                    let (status, reply) = if lines.first().is_some_and(|l| l.starts_with("GET /v2/records")) {
                        let since = lines[0].split("since=").nth(1)
                            .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
                            .and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                        let mut list: Vec<_> = a.records.iter().filter(|(_, r)| r.2 > since)
                            .map(|(id, r)| json!({ "id": id, "stamp": r.0, "data": r.1, "seq": r.2 })).collect();
                        list.sort_by_key(|r| r["seq"].as_i64());
                        (200, json!({ "seq": a.seq, "records": list, "more": false, "now": now_ms() }))
                    } else if lines.first().is_some_and(|l| l.starts_with("POST /v2/records")) {
                        let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        let (mut accepted, mut stale) = (Vec::new(), Vec::new());
                        for r in sent["records"].as_array().into_iter().flatten() {
                            let id = r["id"].as_str().unwrap_or("").to_string();
                            let stamp = r["stamp"].as_str().unwrap_or("").to_string();
                            let data = r["data"].as_str().unwrap_or("").to_string();
                            if let Some(cur) = a.records.get(&id).filter(|c| c.0 >= stamp) {
                                if cur.0 == stamp {
                                    accepted.push(json!({ "id": id, "seq": cur.2 }));
                                } else {
                                    stale.push(json!({ "id": id, "stamp": cur.0, "data": cur.1, "seq": cur.2 }));
                                }
                                continue;
                            }
                            a.seq += 1;
                            let seq = a.seq;
                            accepted.push(json!({ "id": id, "seq": seq }));
                            a.records.insert(id, (stamp, data, seq));
                        }
                        (200, json!({ "seq": a.seq, "accepted": accepted, "stale": stale, "rejected": [], "now": now_ms() }))
                    } else {
                        (404, json!({}))
                    };
                    let reply = reply.to_string();
                    let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
                }
            });
            AccountFake { url, at }
        }

        /// Put a record as another device would have written it.
        fn has(&self, coll: &str, key: &str, value: Value, stamp: &str) {
            let r = records::seal(&ACCOUNT_KEY, coll, key, stamp, Some(value));
            let mut a = self.at.lock().unwrap();
            a.seq += 1;
            let seq = a.seq;
            a.records.insert(r.id, (r.stamp, r.data, seq));
        }
    }

    /// A Link already signed in to [base] as [device], with the account key whose records AccountFake seals.
    fn signed_folder(name: &str, base: &str, device: &str) -> (Arc<Link>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("jasktv-trakt-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let saved = json!({
            "access_secret": "test-access-secret",
            "server": base,
            "token": "jt1.test.token",
            "device_id": device,
            "email": "tv@example.invalid",
            "account_key": jasktv_engine::crypto::key_to_text(&ACCOUNT_KEY),
            "record_rev": 0,
            "tag": "tagtag12",
            "paired_clients": [],
            "paired_mesh_key": null,
            "pair_epoch": 0,
            "left": [],
            "ended_at": null,
        });
        std::fs::write(dir.join("state.json"), saved.to_string()).unwrap();
        (Link::load(dir.join("state.json"), base, 7000, "full", vec![]), dir)
    }

    #[test]
    fn a_refresh_catches_up_first_and_uses_a_newer_device_s_token() {
        let account = AccountFake::start();
        let fake = Fake::start(|method, path, _, headers| match (method, path) {
            ("GET", "/sync/last_activities") if headers.get("authorization").map(String::as_str) == Some("Bearer a2") => (
                200,
                json!({ "movies": { "watched_at": "2026-01-01T00:00:00.000Z" }, "episodes": { "watched_at": "2026-01-01T00:00:00.000Z" } }),
                vec![],
            ),
            ("GET", "/sync/last_activities") => (401, json!({ "error": "invalid_token" }), vec![]),
            ("GET", "/sync/watched/movies") | ("GET", "/sync/watched/shows") => (200, json!([]), vec![]),
            ("POST", "/oauth/token") => (400, json!({ "error": "invalid_grant" }), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _clock = clock(1_800_000_000_000);
        let (link, dir) = signed_folder("refresh-catch-up", &account.url, "device-a");
        connect(&link, "main", "a1", "r1", 1_800_000_000_000 + 30_000);
        // Another device refreshed the grant and saved the newer pair in the account.
        let newer = json!({ "token": "a2", "refresh": "r2", "expiresAt": 1_800_000_000_000i64 + 604_800_000, "user": "sam" });
        account.has("st", &Service::Trakt.connection_key("main"), newer, &future_stamp());
        let trakt = client(&fake.base, link.clone());
        let got = trakt.pull("main", None).unwrap();
        assert!(got.plays.is_empty());
        let conn = stored(&link, "main");
        assert_eq!((conn.token.as_str(), conn.refresh.as_str()), ("a2", "r2"));
        let seen = fake.seen();
        assert!(seen.iter().all(|r| r.path != "/oauth/token"), "the stale cached refresh token must not be spent");
        let activities = seen.iter().find(|r| r.path == "/sync/last_activities").unwrap();
        assert_eq!(activities.headers.get("authorization").map(String::as_str), Some("Bearer a2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_400_from_the_token_endpoint_catches_up_to_the_device_that_spent_the_refresh_token() {
        let account = AccountFake::start();
        let account_for_fake = account.clone();
        let fake = Fake::start(move |method, path, body, headers| match (method, path) {
            ("POST", "/oauth/token") => {
                if body["refresh_token"] == json!("r1") {
                    let newer = json!({ "token": "a2", "refresh": "r2", "expiresAt": 1_800_000_000_000i64 + 604_800_000, "user": "sam" });
                    account_for_fake.has("st", &Service::Trakt.connection_key("main"), newer, &future_stamp());
                }
                (400, json!({ "error": "invalid_grant" }), vec![])
            }
            ("GET", "/sync/last_activities") if headers.get("authorization").map(String::as_str) == Some("Bearer a2") => (
                200,
                json!({ "movies": { "watched_at": "2026-01-01T00:00:00.000Z" }, "episodes": { "watched_at": "2026-01-01T00:00:00.000Z" } }),
                vec![],
            ),
            ("GET", "/sync/last_activities") => (401, json!({ "error": "invalid_token" }), vec![]),
            ("GET", "/sync/watched/movies") | ("GET", "/sync/watched/shows") => (200, json!([]), vec![]),
            _ => (404, json!({}), vec![]),
        });
        let _clock = clock(1_800_000_000_000);
        let (link, dir) = signed_folder("refresh-400", &account.url, "device-a");
        connect(&link, "main", "a1", "r1", 1_800_000_000_000 + 30_000);
        let trakt = client(&fake.base, link.clone());
        let got = trakt.pull("main", None).unwrap();
        assert!(got.plays.is_empty());
        let conn = stored(&link, "main");
        assert_eq!((conn.token.as_str(), conn.refresh.as_str()), ("a2", "r2"));
        let seen = fake.seen();
        let token_calls: Vec<_> = seen.iter().filter(|r| r.path == "/oauth/token").collect();
        assert_eq!(token_calls.len(), 1, "the spent refresh token is tried once, then the account's newer connection is used");
        assert_eq!(token_calls[0].body["refresh_token"], json!("r1"));
        let activities = seen.iter().find(|r| r.path == "/sync/last_activities").unwrap();
        assert_eq!(activities.headers.get("authorization").map(String::as_str), Some("Bearer a2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refreshing_one_profile_does_not_wait_for_another_profiles_token_request() {
        let account = AccountFake::start();
        let gate = Arc::new((Mutex::new((false, false)), std::sync::Condvar::new()));
        let gate_for_fake = gate.clone();
        let inside = Arc::new(AtomicUsize::new(0));
        let inside_for_fake = inside.clone();
        let most = Arc::new(AtomicUsize::new(0));
        let most_for_fake = most.clone();
        let fake = Fake::start(move |method, path, body, _| match (method, path) {
            ("POST", "/oauth/token") => {
                let n = inside_for_fake.fetch_add(1, Ordering::SeqCst) + 1;
                most_for_fake.fetch_max(n, Ordering::SeqCst);
                if body["refresh_token"] == json!("ra") {
                    let (lock, cv) = &*gate_for_fake;
                    let mut g = lock.lock().unwrap();
                    g.0 = true;
                    cv.notify_all();
                    while !g.1 {
                        g = cv.wait(g).unwrap();
                    }
                }
                inside_for_fake.fetch_sub(1, Ordering::SeqCst);
                let (token, refresh) = if body["refresh_token"] == json!("ra") { ("a2", "ra2") } else { ("b2", "rb2") };
                (200, json!({ "access_token": token, "token_type": "bearer", "expires_in": 604800, "refresh_token": refresh, "scope": "public", "created_at": 1 }), vec![])
            }
            _ => (404, json!({}), vec![]),
        });
        let t = 1_800_000_000_000;
        let _clock = clock(t);
        let (link, dir) = signed_folder("refresh-profiles", &account.url, "device-a");
        connect(&link, "a", "a1", "ra", t + 86_400_000);
        connect(&link, "b", "b1", "rb", t + 86_400_000);
        let trakt = client(&fake.base, link.clone());
        let first = trakt.clone();
        let one = std::thread::spawn(move || first.refresh("a").map(|c| c.token));
        let (lock, cv) = &*gate;
        let mut g = lock.lock().unwrap();
        while !g.0 {
            g = cv.wait(g).unwrap();
        }
        drop(g);
        let (tx, rx) = std::sync::mpsc::channel();
        let second = trakt.clone();
        let two = std::thread::spawn(move || {
            let _ = tx.send(second.refresh("b").map(|c| c.token));
        });
        let got = rx.recv_timeout(Duration::from_secs(2));
        let peak = most.load(Ordering::SeqCst);
        {
            let (lock, cv) = &*gate;
            let mut g = lock.lock().unwrap();
            g.1 = true;
            cv.notify_all();
        }
        two.join().unwrap();
        assert_eq!(got.expect("profile b waited for profile a's token request"), Ok("b2".into()));
        assert_eq!(peak, 2, "both profiles' token requests were in flight at once");
        assert_eq!(one.join().unwrap(), Ok("a2".into()));
        assert_eq!(stored(&link, "a").token, "a2");
        assert_eq!(stored(&link, "b").token, "b2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_due_token_is_not_refreshed_while_another_device_holds_the_lease() {
        let account = AccountFake::start();
        let expired = Arc::new(AtomicBool::new(false));
        let expired_for_fake = expired.clone();
        let fake = Fake::start(move |method, path, _, headers| match (method, path) {
            ("GET", "/sync/last_activities")
                if headers.get("authorization").map(String::as_str) == Some("Bearer a1") && !expired_for_fake.load(Ordering::SeqCst) =>
            (
                200,
                json!({ "movies": { "watched_at": "2026-01-01T00:00:00.000Z" }, "episodes": { "watched_at": "2026-01-01T00:00:00.000Z" } }),
                vec![],
            ),
            ("GET", "/sync/last_activities") => (401, json!({ "error": "invalid_token" }), vec![]),
            ("GET", "/sync/watched/movies") | ("GET", "/sync/watched/shows") => (200, json!([]), vec![]),
            ("POST", "/oauth/token") => {
                (200, json!({ "access_token": "a2", "token_type": "bearer", "expires_in": 604800, "refresh_token": "r2", "scope": "public", "created_at": 1 }), vec![])
            }
            _ => (404, json!({}), vec![]),
        });
        let t = 1_800_000_000_000;
        let _clock = clock(t);
        let (link, dir) = signed_folder("refresh-lease", &account.url, "device-a");
        connect(&link, "main", "a1", "r1", t + 30_000);
        let until = link.server_now() + 3_600_000;
        account.has("lease", &Service::Trakt.lease_key("main"), json!({ "holder": "device-b", "rank": 3, "until": until }), &future_stamp());
        assert!(link.catch_up_now());
        let trakt = client(&fake.base, link.clone());
        let got = trakt.pull("main", None).unwrap();
        assert!(got.plays.is_empty());
        assert_eq!(stored(&link, "main").token, "a1", "the still-valid token is used without refreshing");
        // Once it expires, this device still must not spend the shared refresh token while another holds the lease.
        expired.store(true, Ordering::SeqCst);
        TEST_NOW.with(|c| c.set(Some(t + 86_400_000)));
        assert_eq!(trakt.pull("main", None).unwrap_err(), "Another device is syncing Trakt.");
        let seen = fake.seen();
        assert!(seen.iter().all(|r| r.path != "/oauth/token"), "a device without the sync lease must not refresh");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_poll_during_a_token_exchange_waits_instead_of_using_the_code_twice() {
        let gate = Arc::new((Mutex::new((false, false)), std::sync::Condvar::new()));
        let gate_for_fake = gate.clone();
        let tokens = Arc::new(AtomicUsize::new(0));
        let tokens_for_fake = tokens.clone();
        let fake = Fake::start(move |method, path, body, _| match (method, path) {
            ("POST", "/oauth/device/code") => (
                200,
                json!({ "device_code": "d1", "user_code": "RACE1234", "verification_url": "https://auth.trakt.tv/activate", "expires_in": 600, "interval": 2 }),
                vec![],
            ),
            ("POST", "/oauth/device/token") => {
                let n = tokens_for_fake.fetch_add(1, Ordering::SeqCst);
                if n == 0 && body["code"] == json!("d1") {
                    (200, json!({ "access_token": "a1", "token_type": "bearer", "expires_in": 604800, "refresh_token": "r1", "scope": "public", "created_at": 1 }), vec![])
                } else {
                    (409, json!({ "error": "already_used" }), vec![])
                }
            }
            ("GET", "/users/settings") => {
                let (lock, cv) = &*gate_for_fake;
                let mut g = lock.lock().unwrap();
                g.0 = true;
                cv.notify_all();
                while !g.1 {
                    g = cv.wait(g).unwrap();
                }
                (200, json!({ "user": { "username": "sam", "private": false } }), vec![])
            }
            _ => (404, json!({}), vec![]),
        });
        let t = 1_800_000_000_000;
        let (link, dir) = folder("poll-race");
        let trakt = client(&fake.base, link.clone());
        let _main_clock = clock(t);
        trakt.device_start("race").unwrap();
        let first_client = trakt.clone();
        let first = std::thread::spawn(move || {
            let _clock = clock(t + 2_000);
            first_client.device_poll("race")
        });
        let (lock, cv) = &*gate;
        let mut g = lock.lock().unwrap();
        while !g.0 {
            g = cv.wait(g).unwrap();
        }
        TEST_NOW.with(|c| c.set(Some(t + 2_500)));
        let second = trakt.device_poll("race");
        // Past the reserved next interval, but the first poll is still waiting on /users/settings: it stays reserved.
        TEST_NOW.with(|c| c.set(Some(t + 5_000)));
        let third = trakt.device_poll("race");
        g.1 = true;
        cv.notify_all();
        drop(g);
        let first_result = first.join().unwrap();
        assert_eq!(second.unwrap()["state"], json!("pending"), "a poll during the token exchange waits");
        assert_eq!(third.unwrap()["state"], json!("pending"), "a poll after the interval still waits while the exchange is in flight");
        assert_eq!(first_result.unwrap(), json!({ "state": "connected", "user": "sam" }));
        assert_eq!(tokens.load(Ordering::SeqCst), 1, "the code is exchanged once");
        let conn = stored(&link, "race");
        assert_eq!((conn.token.as_str(), conn.refresh.as_str(), conn.user.as_str()), ("a1", "r1", "sam"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn push_returns_the_entries_trakt_did_not_find() {
        let fake = Fake::start(|method, path, _, _| match (method, path) {
            ("POST", "/sync/history") => (
                201,
                json!({ "added": { "movies": 1, "episodes": 0 }, "not_found": { "movies": [{ "ids": { "tmdb": 999 } }], "shows": [], "episodes": [], "seasons": [] } }),
                vec![],
            ),
            _ => (404, json!({}), vec![]),
        });
        let (link, dir) = folder("rejected");
        connect(&link, "main", "a1", "", now_ms() + 86_400_000);
        let trakt = client(&fake.base, link.clone());
        let good = film(42, 1_798_624_800_000);
        let bad = film(999, 1_798_624_800_000);
        let ack = trakt.push("main", &[good.clone(), bad.clone()]).unwrap();
        assert_eq!(ack.rejected, vec![bad], "only the entry Trakt said it did not find is unresolved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disconnecting_during_a_trakt_refresh_cannot_put_the_connection_back() {
        let gate = Arc::new((Mutex::new((false, false)), std::sync::Condvar::new()));
        let g = gate.clone();
        let fake = Fake::start(move |method, path, _, _| match (method, path) {
            ("POST", "/oauth/token") => {
                let (lock, cv) = &*g;
                let mut s = lock.lock().unwrap();
                s.0 = true;
                cv.notify_all();
                while !s.1 {
                    s = cv.wait(s).unwrap();
                }
                (200, json!({ "access_token": "a2", "token_type": "bearer", "expires_in": 604800, "refresh_token": "r2", "scope": "public", "created_at": 1 }), vec![])
            }
            _ => (404, json!({}), vec![]),
        });
        let (link, dir) = folder("refresh-disconnect");
        connect(&link, "main", "a1", "r1", now_ms() + 86_400_000);
        let trakt = client(&fake.base, link.clone());
        let refresher = std::thread::spawn(move || trakt.refresh("main"));
        let (lock, cv) = &*gate;
        let mut s = lock.lock().unwrap();
        while !s.0 {
            s = cv.wait(s).unwrap();
        }
        drop(s);
        let disconnect_link = link.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let disconnector = std::thread::spawn(move || {
            let r = super::super::disconnect_link(&disconnect_link, Service::Trakt, "main");
            let _ = done_tx.send(r);
        });
        let _ = done_rx.recv_timeout(std::time::Duration::from_millis(300));
        {
            let (lock, cv) = &*gate;
            let mut s = lock.lock().unwrap();
            s.1 = true;
            cv.notify_all();
        }
        let _ = refresher.join().unwrap();
        disconnector.join().unwrap();
        assert!(read_connection(&link, "main").is_err(), "the refreshed token was saved after disconnect");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_a_profile_during_a_trakt_refresh_leaves_no_tokens_behind() {
        let gate = Arc::new((Mutex::new((false, false)), std::sync::Condvar::new()));
        let g = gate.clone();
        let fake = Fake::start(move |method, path, _, _| match (method, path) {
            ("POST", "/oauth/token") => {
                let (lock, cv) = &*g;
                let mut s = lock.lock().unwrap();
                s.0 = true;
                cv.notify_all();
                while !s.1 {
                    s = cv.wait(s).unwrap();
                }
                (200, json!({ "access_token": "a2", "token_type": "bearer", "expires_in": 604800, "refresh_token": "r2", "scope": "public", "created_at": 1 }), vec![])
            }
            _ => (404, json!({}), vec![]),
        });
        let (link, dir) = folder("refresh-forget");
        connect(&link, "main", "a1", "r1", now_ms() + 86_400_000);
        let trakt = client(&fake.base, link.clone());
        let refresher = std::thread::spawn(move || trakt.refresh("main"));
        let (lock, cv) = &*gate;
        let mut s = lock.lock().unwrap();
        while !s.0 {
            s = cv.wait(s).unwrap();
        }
        drop(s);
        let forget_link = link.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let deleter = std::thread::spawn(move || {
            let r = super::super::forget_link(&forget_link, "main");
            let _ = done_tx.send(r);
        });
        let _ = done_rx.recv_timeout(std::time::Duration::from_millis(300));
        {
            let (lock, cv) = &*gate;
            let mut s = lock.lock().unwrap();
            s.1 = true;
            cv.notify_all();
        }
        let _ = refresher.join().unwrap();
        deleter.join().unwrap();
        assert!(read_connection(&link, "main").is_err(), "the refreshed token re-created a deleted profile's connection");
        let _ = std::fs::remove_dir_all(&dir);
    }

}
