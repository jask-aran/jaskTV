//! IntroDB's intro times, as a fallback only where this device has no intro marker of its own: probe chapters, a
//! fingerprint ("fp") or a classifier ("model", complete or provisional). A lookup never writes into "sk", never asks
//! for your own files, and returns None on any doubt, failure or slow service so playback carries on as it did.
//! Answers are kept for a week; failures are held in memory only, so a restart or a later play tries again.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const BASE: &str = "https://api.introdb.app";

#[cfg(test)]
thread_local! { static TEST_BASE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }

/// Runs `f` with IntroDB's base address pointed at a local stand-in for this thread's lookups.
#[cfg(test)]
pub(super) fn with_test_base<R>(base: &str, f: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) { TEST_BASE.with(|b| *b.borrow_mut() = None); }
    }
    TEST_BASE.with(|b| *b.borrow_mut() = Some(base.to_string()));
    let _reset = Reset;
    f()
}

/// Serialises tests that share IntroDB's running and hold maps or its test hook.
#[cfg(test)]
pub(super) fn lock_tests() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

fn base() -> String {
    #[cfg(test)]
    if let Some(b) = TEST_BASE.with(|b| b.borrow().clone()) { return b; }
    BASE.to_string()
}
/// How long a cached answer is trusted.
const KEEP: i64 = 7 * 86_400_000;
/// A segments answer is a few hundred bytes; nothing larger is read into memory.
const MOST: usize = 64 * 1024;
/// The whole lookup's deadline: the caller waits at most this for the worker (DNS included).
const WAIT: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 1500 });
const CONNECT: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 500 });
/// How long a failed lookup is remembered in memory, so a playing title isn't asked again on every poll.
const HOLD: Duration = if cfg!(test) { Duration::from_millis(200) } else { Duration::from_secs(180) };
/// 404 means IntroDB has nothing for this title; held longer than a passing failure, still only in memory.
const MISSING: Duration = if cfg!(test) { Duration::from_millis(900) } else { Duration::from_secs(6 * 3600) };
/// The longest Retry-After we'll honour, in seconds (a day).
const RETRY_MOST: u64 = 86_400;
/// Active failure holds kept in memory at once.
const HOLDS_MOST: usize = 256;

#[derive(Serialize, Deserialize)]
struct Cached {
    at: i64,
    intro: Option<[f64; 2]>,
}

/// One request at a time per answer: two first looks and a later poll share whatever the thread finds.
struct Running {
    started: Instant,
    done: Mutex<Option<Option<[f64; 2]>>>,
    ready: Condvar,
}

struct Finish {
    path: PathBuf,
    flight: Arc<Running>,
    result: Option<Option<[f64; 2]>>,
}

impl Drop for Finish {
    fn drop(&mut self) {
        // Drop the flight before announcing its answer, so a waiter that wakes never joins a finished flight again.
        {
            let mut map = running().lock().unwrap_or_else(|e| e.into_inner());
            if map.get(&self.path).is_some_and(|f| Arc::ptr_eq(f, &self.flight)) {
                map.remove(&self.path);
            }
        }
        {
            let mut done = self.flight.done.lock().unwrap_or_else(|e| e.into_inner());
            if done.is_none() { *done = Some(self.result.take().unwrap_or(None)); }
        }
        self.flight.ready.notify_all();
    }
}

fn agent() -> &'static ureq::Agent {
    static HTTP: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    HTTP.get_or_init(|| ureq::AgentBuilder::new().redirects(0).timeout_connect(CONNECT).timeout(WAIT).user_agent("jaskTV").build())
}

fn running() -> &'static Mutex<HashMap<PathBuf, Arc<Running>>> {
    static RUNNING: std::sync::OnceLock<Mutex<HashMap<PathBuf, Arc<Running>>>> = std::sync::OnceLock::new();
    RUNNING.get_or_init(|| Mutex::new(HashMap::new()))
}

/// When a failed lookup for a cache path may be tried again. In memory only; a restart asks again.
fn holds() -> &'static Mutex<HashMap<PathBuf, Instant>> {
    static HOLDS: std::sync::OnceLock<Mutex<HashMap<PathBuf, Instant>>> = std::sync::OnceLock::new();
    HOLDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn held(path: &Path) -> bool {
    let now = Instant::now();
    let mut map = holds().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(path) {
        Some(until) if now < *until => true,
        Some(_) => { map.remove(path); false }
        None => false,
    }
}

fn keep_hold(map: &mut HashMap<PathBuf, Instant>, path: &Path, until: Instant, now: Instant) {
    if map.len() >= HOLDS_MOST { map.retain(|_, until| *until > now); }
    while map.len() >= HOLDS_MOST {
        let Some(oldest) = map.iter().min_by_key(|(_, until)| **until).map(|(path, _)| path.to_path_buf()) else { break };
        map.remove(&oldest);
    }
    map.insert(path.to_path_buf(), until);
}

fn hold(path: &Path, wait: Duration) {
    let now = Instant::now();
    let until = now.checked_add(wait).unwrap_or(now);
    let mut map = holds().lock().unwrap_or_else(|e| e.into_inner());
    keep_hold(&mut map, path, until, now);
}

/// The running request for a path, or a new one when none is running and no hold landed after the caller's first check.
fn join(path: &Path) -> Option<(Arc<Running>, bool)> {
    let mut map = running().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = map.get(path) {
        return Some((f.clone(), false));
    }
    if held(path) { return None; }
    let f = Arc::new(Running { started: Instant::now(), done: Mutex::new(None), ready: Condvar::new() });
    map.insert(path.to_path_buf(), f.clone());
    Some((f, true))
}

/// IntroDB's `/segments` `intro` in milliseconds, returned as seconds for players. None for a missing, backwards or
/// absurd range, so an answer with nonsense in it is not mistaken for a real one.
pub(super) fn parse_segments(v: &Value) -> Option<[f64; 2]> {
    let intro = v.get("intro")?.as_object()?;
    let start = intro.get("start_ms")?.as_i64()?;
    let end = intro.get("end_ms")?.as_i64()?;
    if start < 0 || end <= start || end > 86_400_000 { return None; }
    let range = [start as f64 / 1000.0, end as f64 / 1000.0];
    sound(range).then_some(range)
}

fn sound(range: [f64; 2]) -> bool {
    range[0].is_finite() && range[1].is_finite() && range[0] >= 0.0 && range[1] > range[0] && range[1] <= 86_400.0
}

/// The OpenAPI pattern `^tt[0-9]{7,8}`, anchored: an IMDb id is also part of the cache file's name and the URL.
fn valid_imdb(imdb: &str) -> bool {
    let Some(digits) = imdb.strip_prefix("tt") else { return false };
    (digits.len() == 7 || digits.len() == 8) && digits.bytes().all(|b| b.is_ascii_digit())
}

fn marked(v: &Value) -> bool {
    v.get("intro").and_then(Value::as_array).is_some_and(|a| a.len() == 2 && a.iter().all(|x| x.as_f64().is_some_and(|n| n.is_finite())))
}

/// A fresh cached answer. `Some(None)` is a cached "no intro"; `None` means ask again.
fn read_cache(path: &Path, now: i64) -> Option<Option<[f64; 2]>> {
    let held: Cached = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let age = now.checked_sub(held.at)?;
    if age < 0 || age >= KEEP { return None; }
    match held.intro {
        None => Some(None),
        Some(range) if sound(range) => Some(Some(range)),
        Some(_) => None,
    }
}

enum Fetched {
    /// A valid documented answer: a range, or None for a documented "no intro".
    Answer(Option<[f64; 2]>),
    /// 404: nothing for this title.
    Missing,
    /// 429: Retry-After, or our short hold when it gave none.
    Later(Duration),
    /// Any other failure or nonsense answer.
    Failed,
}

fn retry_after(header: Option<&str>) -> Duration {
    header
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map_or(HOLD, |secs| Duration::from_secs(secs.clamp(1, RETRY_MOST)))
}

/// GET `/segments`, anonymous. Failures come back as `Fetched` so the caller can hold them in memory only.
fn fetch(http: &ureq::Agent, base: &str, imdb: &str, show: bool, season: Option<i64>, episode: Option<i64>) -> Fetched {
    let base = base.trim_end_matches('/');
    let id = crate::search::enc(imdb);
    let url = if show {
        let (Some(s), Some(e)) = (season, episode) else { return Fetched::Failed };
        format!("{base}/segments?imdb_id={id}&season={s}&episode={e}")
    } else {
        format!("{base}/segments?imdb_id={id}&is_movie=true")
    };
    let reply = match http.get(&url).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => return Fetched::Missing,
        Err(ureq::Error::Status(429, r)) => return Fetched::Later(retry_after(r.header("Retry-After"))),
        Err(_) => return Fetched::Failed,
    };
    if reply.status() != 200 { return Fetched::Failed; }
    let mut body = Vec::new();
    if reply.into_reader().take(MOST as u64 + 1).read_to_end(&mut body).is_err() || body.len() > MOST { return Fetched::Failed; }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return Fetched::Failed };
    let Some(intro) = v.get("intro") else { return Fetched::Failed };
    if intro.is_null() { return Fetched::Answer(None); }
    match parse_segments(&v) {
        Some(range) => Fetched::Answer(Some(range)),
        None => Fetched::Failed,
    }
}

fn run_lookup(http: ureq::Agent, path: PathBuf, imdb: String, base: String, show: bool, season: Option<i64>, episode: Option<i64>) -> Option<[f64; 2]> {
    #[cfg(test)]
    worker_starts().fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if held(&path) { return None; }
    if let Some(intro) = read_cache(&path, now_ms()) { return intro; }
    match fetch(&http, &base, &imdb, show, season, episode) {
        Fetched::Answer(answer) => {
            if let Ok(text) = serde_json::to_string(&Cached { at: now_ms(), intro: answer }) {
                if let Err(e) = crate::link::write_kept(&path, &text) {
                    eprintln!("introdb: can't keep an answer in {}: {e}", path.display());
                }
            }
            answer
        }
        Fetched::Missing => { hold(&path, MISSING); None }
        Fetched::Later(wait) => { hold(&path, wait); None }
        Fetched::Failed => { hold(&path, HOLD); None }
    }
}

impl Api {
    /// IntroDB's intro for a film or episode this device has no intro for. None on any doubt or failure.
    pub(super) fn lookup(&self, core: &Core, key: &str, imdb: &str, show: bool, season: Option<i64>, episode: Option<i64>) -> Option<[f64; 2]> {
        let shared = core.link.shared("sk", key);
        let base = base();
        self.lookup_with(key, imdb, show, season, episode, shared.as_ref(), &base)
    }

    fn lookup_with(&self, key: &str, imdb: &str, show: bool, season: Option<i64>, episode: Option<i64>, shared: Option<&Value>, base: &str) -> Option<[f64; 2]> {
        self.lookup_using(key, imdb, show, season, episode, shared, base, ureq::Agent::clone(agent()))
    }

    fn lookup_using(&self, key: &str, imdb: &str, show: bool, season: Option<i64>, episode: Option<i64>, shared: Option<&Value>, base: &str, http: ureq::Agent) -> Option<[f64; 2]> {
        if key.starts_with("own:") || !valid_imdb(imdb) { return None; }
        let (season, episode) = if show {
            match (season, episode) {
                (Some(s), Some(e)) if s >= 1 && e >= 1 => (s, e),
                _ => return None,
            }
        } else {
            (0, 0)
        };
        if self.has_intro_marker(key, shared) { return None; }
        let path = self.cache_path(imdb, season, episode);
        if let Some(intro) = read_cache(&path, now_ms()) { return intro; }
        if held(&path) { return None; }
        #[cfg(test)]
        {
            let hook = *test_hook().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hook) = hook { hook(&path); }
        }
        let Some((flight, leader)) = join(&path) else { return None };
        if leader {
            let (worker_path, worker_flight, worker_imdb, worker_base) = (path.clone(), flight.clone(), imdb.to_string(), base.to_string());
            let spawned = std::thread::Builder::new().name("jasktv-introdb".into()).spawn(move || {
                let mut finish = Finish { path: worker_path, flight: worker_flight, result: None };
                let result = run_lookup(http, finish.path.clone(), worker_imdb, worker_base, show, show.then_some(season), show.then_some(episode));
                finish.result = Some(result);
            });
            if spawned.is_err() {
                hold(&path, HOLD);
                {
                    let mut map = running().lock().unwrap_or_else(|e| e.into_inner());
                    if map.get(&path).is_some_and(|f| Arc::ptr_eq(f, &flight)) {
                        map.remove(&path);
                    }
                }
                *flight.done.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
                flight.ready.notify_all();
                return None;
            }
        }
        let left = WAIT.checked_sub(flight.started.elapsed()).unwrap_or_default();
        if left.is_zero() {
            let done = flight.done.lock().unwrap_or_else(|e| e.into_inner());
            return done.as_ref().and_then(|r| *r);
        }
        let deadline = Instant::now().checked_add(left).unwrap_or_else(Instant::now);
        let mut done = flight.done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(result) = *done { return result; }
            let Some(remain) = deadline.checked_duration_since(Instant::now()) else { return None };
            if remain.is_zero() { return None; }
            let (guard, timeout) = flight.ready.wait_timeout(done, remain).unwrap_or_else(|e| e.into_inner());
            done = guard;
            if timeout.timed_out() {
                return done.as_ref().and_then(|r| *r);
            }
        }
    }

    fn cache_path(&self, imdb: &str, season: i64, episode: i64) -> PathBuf {
        self.dir.join(format!("introdb-{imdb}-{season}-{episode}.json"))
    }

    fn has_intro_marker(&self, key: &str, shared: Option<&Value>) -> bool {
        if shared.is_some_and(marked) { return true; }
        let local = self.skips.lock().unwrap().get(key).and_then(|v| serde_json::from_str::<Value>(v.get()).ok());
        if local.as_ref().is_some_and(marked) { return true; }
        if self.probes.lock().unwrap().get(key).is_some_and(marked) { return true; }
        if self.model_partial.lock().unwrap().contains_key(&(key.to_string(), true)) { return true; }
        self.files.of(key).is_some_and(|v| marked(&v))
    }
}

#[cfg(test)]
fn test_hook() -> &'static Mutex<Option<fn(&Path)>> {
    static HOOK: std::sync::OnceLock<Mutex<Option<fn(&Path)>>> = std::sync::OnceLock::new();
    HOOK.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
fn worker_starts() -> &'static std::sync::atomic::AtomicUsize {
    static STARTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    &STARTS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// IntroDB's running/holds maps are process-wide; one test at a time keeps their counts exact.
    fn alone() -> std::sync::MutexGuard<'static, ()> {
        let guard = super::lock_tests();
        *test_hook().lock().unwrap_or_else(|e| e.into_inner()) = None;
        guard
    }

    fn wait_no_flights() {
        for _ in 0..500 {
            if running().lock().unwrap_or_else(|e| e.into_inner()).is_empty() { return; }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[derive(Default)]
    struct Asked {
        answers: VecDeque<(u16, String, Vec<(String, String)>)>,
        urls: Vec<String>,
        methods: Vec<String>,
        headers: Vec<Vec<(String, String)>>,
    }

    fn pretend_owned(answers: Vec<(u16, String, Vec<(String, String)>)>, delay: Duration) -> (String, Arc<Mutex<Asked>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let state = Arc::new(Mutex::new(Asked { answers: answers.into(), ..Default::default() }));
        let at = state.clone();
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                let (code, body, headers) = {
                    let mut s = at.lock().unwrap();
                    s.methods.push(r.method().as_str().to_string());
                    s.urls.push(r.url().to_string());
                    s.headers.push(r.headers().iter().map(|h| (h.field.as_str().as_str().to_ascii_lowercase(), h.value.as_str().to_string())).collect());
                    s.answers.pop_front().unwrap_or_else(|| (500, "{}".to_string(), Vec::new()))
                };
                if !delay.is_zero() { std::thread::sleep(delay); }
                let mut reply = tiny_http::Response::from_string(body).with_status_code(code);
                for (name, value) in headers {
                    reply = reply.with_header(tiny_http::Header::from_bytes(name.into_bytes(), value.into_bytes()).unwrap());
                }
                let _ = r.respond(reply);
            }
        });
        (base, state)
    }

    fn pretend(answers: &[(u16, &'static str)], delay: Duration) -> (String, Arc<Mutex<Asked>>) {
        pretend_owned(answers.iter().map(|&(code, body)| (code, body.to_string(), Vec::new())).collect(), delay)
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jasktv-introdb-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn looker(name: &str) -> (Arc<Api>, PathBuf) {
        let dir = folder(name);
        (Api::new(dir.clone()), dir)
    }

    fn count(state: &Arc<Mutex<Asked>>) -> usize {
        state.lock().unwrap().urls.len()
    }

    fn payload() -> &'static str {
        r#"{"imdb_id":"tt1234567","media_type":"tv","season":1,"episode":2,"intro":{"start_ms":1500,"end_ms":3000,"start_sec":1.5,"end_sec":3.0,"confidence":0.9,"submission_count":2,"updated_at":"2026-12-31T00:00:00Z"},"recap":null,"outro":null,"post_credits":null}"#
    }

    #[test]
    fn segments_are_read_in_seconds_and_only_when_the_intro_makes_sense() {
        let _one = alone();
        let good = json!({"intro":{"start_ms":185000,"end_ms":202500}});
        assert_eq!(parse_segments(&good), Some([185.0, 202.5]));
        for bad in [
            json!({}),
            json!({"intro":null}),
            json!({"intro":{"start_ms":"1","end_ms":2}}),
            json!({"intro":{"start_ms":10,"end_ms":10}}),
            json!({"intro":{"start_ms":20,"end_ms":10}}),
            json!({"intro":{"start_ms":-1,"end_ms":10}}),
            json!({"intro":{"start_ms":1}}),
            json!({"intro":{"start_ms":1,"end_ms":86_400_001}}),
            json!([]),
        ] {
            assert_eq!(parse_segments(&bad), None, "{bad}");
        }
    }

    #[test]
    fn an_episode_asks_segments_anonymously_and_reads_the_range_in_seconds() {
        let _one = alone();
        let (api, dir) = looker("episode");
        let (base, asked) = pretend(&[(200, payload())], Duration::ZERO);
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), Some([1.5, 3.0]));
        let s = asked.lock().unwrap();
        assert_eq!(s.urls, ["/segments?imdb_id=tt1234567&season=1&episode=2"]);
        assert_eq!(s.methods, ["GET"]);
        assert!(s.headers[0].iter().all(|(k, _)| k != "x-api-key" && k != "authorization"), "anonymous: no key is sent");
        drop(s);
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_film_is_asked_with_is_movie_and_no_season() {
        let _one = alone();
        let (api, dir) = looker("movie");
        let body = r#"{"is_movie":true,"intro":{"start_ms":65000,"end_ms":90000,"start_sec":65.0,"end_sec":90.0,"confidence":1,"submission_count":1,"updated_at":"2026-12-31T00:00:00Z"},"recap":null,"outro":null,"post_credits":null}"#;
        let (base, asked) = pretend(&[(200, body)], Duration::ZERO);
        assert_eq!(api.lookup_with("movie|p|1", "tt7654321", false, None, None, None, &base), Some([65.0, 90.0]));
        assert_eq!(asked.lock().unwrap().urls, ["/segments?imdb_id=tt7654321&is_movie=true"]);
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_good_answer_is_kept_for_a_week_and_does_not_ask_again() {
        let _one = alone();
        let (api, dir) = looker("cache");
        let (base, asked) = pretend(&[(200, payload())], Duration::ZERO);
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), Some([1.5, 3.0]));
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), Some([1.5, 3.0]));
        assert_eq!(count(&asked), 1, "the second look is answered from the cache");
        let path = api.cache_path("tt1234567", 1, 2);
        assert!(path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let (base2, asked2) = pretend(&[(200, r#"{"intro":{"start_ms":1000,"end_ms":2000}}"#)], Duration::ZERO);
        assert_eq!(api.lookup_with("ep|p|7/2", "tt1234567", true, Some(1), Some(3), None, &base2), Some([1.0, 2.0]));
        assert_eq!(count(&asked2), 1, "another episode has its own answer");
        crate::link::write_kept(&path, &json!({"at": now_ms() - KEEP - 1, "intro": [9.0, 10.0]}).to_string()).unwrap();
        let (base3, asked3) = pretend(&[(200, payload())], Duration::ZERO);
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base3), Some([1.5, 3.0]));
        assert_eq!(count(&asked3), 1, "an answer past its week is asked for again");
        crate::link::write_kept(&path, &json!({"at": now_ms() + KEEP, "intro": [9.0, 10.0]}).to_string()).unwrap();
        let (base4, asked4) = pretend(&[(200, payload())], Duration::ZERO);
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base4), Some([1.5, 3.0]));
        assert_eq!(count(&asked4), 1, "a timestamp ahead of this clock is not trusted");
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn not_found_null_and_server_errors_are_read_and_failures_are_held_in_memory_only() {
        let _one = alone();
        let (api, dir) = looker("answers");
        let (base, asked) = pretend(&[
            (404, r#"{"error":"Intro not found"}"#),
            (404, r#"{"error":"Intro not found"}"#),
            (500, r#"{"error":"boom"}"#),
            (500, r#"{"error":"boom"}"#),
            (200, r#"{"intro":null,"recap":null,"outro":null,"post_credits":null}"#),
        ], Duration::ZERO);
        // 404: held past the short failure hold, retried only after the longer missing hold; never on disk.
        assert_eq!(api.lookup_with("movie|p|1", "tt1111111", false, None, None, None, &base), None);
        assert_eq!(api.lookup_with("movie|p|1", "tt1111111", false, None, None, None, &base), None);
        assert_eq!(count(&asked), 1, "a 404 is held, not asked again at once");
        assert!(!api.cache_path("tt1111111", 0, 0).exists(), "a failure is not kept on disk");
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(api.lookup_with("movie|p|1", "tt1111111", false, None, None, None, &base), None);
        assert_eq!(count(&asked), 1, "a 404 outlasts the short failure hold");
        std::thread::sleep(Duration::from_millis(750));
        assert_eq!(api.lookup_with("movie|p|1", "tt1111111", false, None, None, None, &base), None);
        assert_eq!(count(&asked), 2, "after the 404 hold it is tried again");
        assert_eq!(api.lookup_with("movie|p|1", "tt1111111", false, None, None, None, &base), None);
        assert_eq!(count(&asked), 2, "and held again after the second 404");
        // 500: held for the short failure time, then tried again; never on disk.
        assert_eq!(api.lookup_with("movie|p|2", "tt2222222", false, None, None, None, &base), None);
        assert_eq!(api.lookup_with("movie|p|2", "tt2222222", false, None, None, None, &base), None);
        assert_eq!(count(&asked), 3, "a 500 is held, not asked again at once");
        assert!(!api.cache_path("tt2222222", 0, 0).exists(), "a failure is not kept on disk");
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(api.lookup_with("movie|p|2", "tt2222222", false, None, None, None, &base), None);
        assert_eq!(count(&asked), 4, "after the failure hold it is tried again");
        assert_eq!(api.lookup_with("movie|p|2", "tt2222222", false, None, None, None, &base), None);
        assert_eq!(count(&asked), 4, "and held again after the second 500");
        // A documented null intro is a real answer and is kept on disk.
        assert_eq!(api.lookup_with("movie|p|3", "tt3333333", false, None, None, None, &base), None);
        let null_path = api.cache_path("tt3333333", 0, 0);
        let kept: Value = serde_json::from_str(&std::fs::read_to_string(&null_path).expect("a documented null intro is kept on disk")).unwrap();
        assert_eq!(kept["intro"], Value::Null, "the cached answer says there is no intro");
        assert_eq!(api.lookup_with("movie|p|3", "tt3333333", false, None, None, None, &base), None);
        assert_eq!(count(&asked), 5, "a documented null intro is a real answer and is kept");
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(api.lookup_with("movie|p|3", "tt3333333", false, None, None, None, &base), None);
        assert_eq!(count(&asked), 5, "the null answer is still served from disk past the memory hold");
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_rate_limit_waits_as_long_as_it_was_told_and_does_not_write_a_cache_file() {
        let _one = alone();
        let (api, dir) = looker("rate");
        let (base, asked) = pretend_owned(
            vec![
                (429, r#"{"error":"slow down"}"#.to_string(), vec![("Retry-After".to_string(), "1".to_string())]),
                (200, payload().to_string(), Vec::new()),
            ],
            Duration::ZERO,
        );
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), None);
        assert_eq!(count(&asked), 1);
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), None);
        assert_eq!(count(&asked), 1, "Retry-After is honoured");
        assert!(!api.cache_path("tt1234567", 1, 2).exists(), "a rate limit is not kept on disk");
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), None);
        assert_eq!(count(&asked), 1, "still held past the short failure hold, until Retry-After");
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), Some([1.5, 3.0]));
        assert_eq!(count(&asked), 2, "after Retry-After it asks again");
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nonsense_and_oversized_answers_are_not_kept_as_good() {
        let _one = alone();
        let (api, dir) = looker("nonsense");
        let huge = format!("{{\"intro\":{{\"start_ms\":1000,\"end_ms\":2000}},\"pad\":\"{}\"}}", "x".repeat(MOST));
        let (base, asked) = pretend_owned(
            vec![
                (200, r#"{"intro":{"start_ms":"soon","end_ms":3000}}"#.to_string(), Vec::new()),
                (200, huge, Vec::new()),
                (200, payload().to_string(), Vec::new()),
            ],
            Duration::ZERO,
        );
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), None);
        assert_eq!(count(&asked), 1, "a nonsense answer is not kept as good");
        assert!(!api.cache_path("tt1234567", 1, 2).exists());
        // The failure hold is only for a short time; after it, the next answer is read.
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), None);
        assert_eq!(count(&asked), 2, "an oversized answer is not kept as good");
        assert!(!api.cache_path("tt1234567", 1, 2).exists());
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), Some([1.5, 3.0]));
        assert_eq!(count(&asked), 3);
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn your_own_files_a_missing_imdb_or_unknown_numbering_never_ask_anyone() {
        let _one = alone();
        let (api, dir) = looker("guards");
        let (base, asked) = pretend(&[], Duration::ZERO);
        for (key, imdb, show, season, episode) in [
            ("own:1", "tt1234567", false, None, None),
            ("own:jf-1", "tt1234567", false, None, None),
            ("ep|p|7/1", "", true, Some(1), Some(2)),
            ("ep|p|7/1", "tt", true, Some(1), Some(2)),
            ("ep|p|7/1", "tt123456", true, Some(1), Some(2)),
            ("ep|p|7/1", "tt123456789", true, Some(1), Some(2)),
            ("ep|p|7/1", "tt123456a", true, Some(1), Some(2)),
            ("ep|p|7/1", "tt1234567&season=9", true, Some(1), Some(2)),
            ("ep|p|7/1", "tt1234567", true, None, Some(2)),
            ("ep|p|7/1", "tt1234567", true, Some(1), None),
            ("ep|p|7/1", "tt1234567", true, Some(0), Some(2)),
            ("ep|p|7/1", "tt1234567", true, Some(1), Some(0)),
            ("ep|p|7/1", "tt1234567", true, None, None),
        ] {
            assert_eq!(api.lookup_with(key, imdb, show, season, episode, None, &base), None, "{key} {imdb} {show} {season:?} {episode:?}");
        }
        assert_eq!(count(&asked), 0);
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_probe_fingerprint_or_model_marker_wins_and_is_never_asked_over() {
        let _one = alone();
        let (api, dir) = looker("markers");
        let (base, asked) = pretend(&[(200, payload())], Duration::ZERO);
        let key = "ep|p|7/1";
        for (src, range) in [("model", [10.0, 20.0]), ("fp", [11.0, 21.0])] {
            api.skips.lock().unwrap().insert(key.into(), serde_json::value::to_raw_value(&json!({"intro": range, "introSrc": src})).unwrap());
            assert_eq!(api.lookup_with(key, "tt1234567", true, Some(1), Some(2), None, &base), None, "{src} wins");
            let text = api.skips.lock().unwrap().get(key).unwrap().get().to_string();
            let kept: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(kept["intro"], json!(range), "the marker is left as it was");
        }
        assert_eq!(count(&asked), 0);
        api.skips.lock().unwrap().remove(key);
        api.probes.lock().unwrap().insert(key.into(), json!({"duration": 100.0, "intro": [12.0, 22.0]}));
        assert_eq!(api.lookup_with(key, "tt1234567", true, Some(1), Some(2), None, &base), None, "a probe chapter wins");
        assert_eq!(api.probes.lock().unwrap().get(key).unwrap()["intro"], json!([12.0, 22.0]));
        api.probes.lock().unwrap().remove(key);
        api.model_partial.lock().unwrap().insert((key.to_string(), true), [10.0, 40.0]);
        assert_eq!(api.lookup_with(key, "tt1234567", true, Some(1), Some(2), None, &base), None, "a provisional model intro wins");
        assert_eq!(api.model_partial.lock().unwrap().get(&(key.to_string(), true)).copied(), Some([10.0, 40.0]));
        api.model_partial.lock().unwrap().remove(&(key.to_string(), true));
        let on_disk = "ep|p|9/1";
        api.files.keep(on_disk, &json!({"intro": [12.0, 22.0]}));
        assert_eq!(api.lookup_with(on_disk, "tt1234568", true, Some(1), Some(1), None, &base), None, "a probe intro saved in files.db wins");
        assert_eq!(api.files.of(on_disk).unwrap()["intro"], json!([12.0, 22.0]), "the marker on disk is left as it was");
        assert_eq!(count(&asked), 0);
        let shared = json!({"intro": [13.0, 23.0], "introSrc": "fp"});
        assert_eq!(api.lookup_with(key, "tt1234567", true, Some(1), Some(2), Some(&shared), &base), None, "a shared marker wins");
        assert_eq!(count(&asked), 0);
        assert_eq!(api.lookup_with(key, "tt1234567", true, Some(1), Some(2), None, &base), Some([1.5, 3.0]));
        assert_eq!(count(&asked), 1);
        assert!(api.skips.lock().unwrap().is_empty() && api.probes.lock().unwrap().is_empty() && api.model_partial.lock().unwrap().is_empty(), "IntroDB is not written back as our marker");
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_slow_service_times_out_with_none_and_changes_nothing_that_plays() {
        let _one = alone();
        let (api, dir) = looker("timeout");
        api.probes.lock().unwrap().insert("ep|p|7/1".into(), json!({"duration": 100.0, "intro": null}));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                std::thread::sleep(Duration::from_secs(2));
                drop(stream);
            }
        });
        let began = Instant::now();
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), None);
        assert!(began.elapsed() < Duration::from_secs(1), "waited {}", began.elapsed().as_secs_f64());
        assert_eq!(api.probes.lock().unwrap().get("ep|p|7/1").unwrap()["intro"], Value::Null, "the probe is as it was");
        assert!(api.skips.lock().unwrap().is_empty());
        assert!(!api.cache_path("tt1234567", 1, 2).exists(), "a failure is not kept");
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_hanging_resolver_is_bounded_by_the_lookup_not_the_agent() {
        let _one = alone();
        let (api, dir) = looker("resolver");
        let resolved = Arc::new(AtomicUsize::new(0));
        let counting = resolved.clone();
        let http = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(CONNECT)
            .timeout(WAIT)
            .resolver(move |_: &str| -> std::io::Result<Vec<std::net::SocketAddr>> {
                counting.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_secs(2));
                Ok(vec![])
            })
            .build();
        let began = Instant::now();
        assert_eq!(api.lookup_using("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, "http://introdb.invalid", http.clone()), None);
        assert!(began.elapsed() < Duration::from_secs(1), "the outer limit held: waited {}", began.elapsed().as_secs_f64());
        for _ in 0..100 {
            if resolved.load(Ordering::SeqCst) > 0 { break; }
            std::thread::sleep(Duration::from_millis(5));
        }
        let again = Instant::now();
        assert_eq!(api.lookup_using("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, "http://introdb.invalid", http), None);
        assert!(again.elapsed() < Duration::from_millis(100), "a running lookup isn't started twice");
        assert_eq!(resolved.load(Ordering::SeqCst), 1, "one request per answer while it runs");
        assert!(!api.cache_path("tt1234567", 1, 2).exists());
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_hold_recorded_between_the_first_check_and_the_lock_stops_the_next_request() {
        let _one = alone();
        wait_no_flights();
        let (api, dir) = looker("hold-race");
        let (base, asked) = pretend(&[(200, payload())], Duration::ZERO);
        let path = api.cache_path("tt1234567", 1, 2);
        let starts = worker_starts().load(Ordering::SeqCst);
        // A worker records its hold and drops its flight after the caller's first `held` check and before lookup_using joins.
        *test_hook().lock().unwrap_or_else(|e| e.into_inner()) = Some(|p| hold(p, Duration::from_secs(60)));
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), None);
        *test_hook().lock().unwrap_or_else(|e| e.into_inner()) = None;
        {
            let map = holds().lock().unwrap_or_else(|e| e.into_inner());
            assert!(map.get(&path).is_some_and(|until| *until > Instant::now()), "the hook's hold landed after the first check");
        }
        assert!(!running().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&path), "the locked recheck reserves no flight");
        assert_eq!(worker_starts().load(Ordering::SeqCst), starts, "no worker is started for a held path");
        assert_eq!(count(&asked), 0, "no request is sent during the hold");
        assert_eq!(api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base), None);
        assert_eq!(count(&asked), 0, "the next lookup while held still asks nothing");
        assert!(!running().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&path));
        let http = ureq::Agent::clone(agent());
        assert_eq!(run_lookup(http, path.clone(), "tt1234567".to_string(), base, true, Some(1), Some(2)), None);
        assert_eq!(count(&asked), 0, "a worker entering after the hold checks it before fetching");
        holds().lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn holds_keep_at_most_256_entries_and_evict_the_earliest() {
        let _one = alone();
        wait_no_flights();
        holds().lock().unwrap_or_else(|e| e.into_inner()).clear();
        for i in 0..HOLDS_MOST as u64 {
            hold(&PathBuf::from(format!("/holds/{i}")), Duration::from_secs(100 + i));
        }
        let earliest = {
            let map = holds().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(map.len(), HOLDS_MOST);
            map.iter().min_by_key(|(_, until)| **until).map(|(path, _)| path.to_path_buf()).unwrap()
        };
        assert_eq!(earliest, PathBuf::from("/holds/0"));
        let newest = PathBuf::from(format!("/holds/{HOLDS_MOST}"));
        hold(&newest, Duration::from_secs(500));
        {
            let map = holds().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(map.len(), HOLDS_MOST, "the 257th hold replaces one instead of growing the map");
            assert!(map.contains_key(&newest));
            assert!(!map.contains_key(&earliest), "the earliest expiry was evicted");
        }
        holds().lock().unwrap_or_else(|e| e.into_inner()).retain(|path, _| !path.starts_with("/holds/"));
    }

    #[test]
    fn two_first_looks_at_one_episode_share_a_single_request() {
        let _one = alone();
        let (api, dir) = looker("flights");
        let (base, asked) = pretend(&[(200, payload()), (200, payload())], Duration::from_millis(100));
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let ask = |api: Arc<Api>, base: String, barrier: Arc<std::sync::Barrier>| {
            std::thread::spawn(move || {
                barrier.wait();
                api.lookup_with("ep|p|7/1", "tt1234567", true, Some(1), Some(2), None, &base)
            })
        };
        let a = ask(api.clone(), base.clone(), barrier.clone());
        let b = ask(api.clone(), base, barrier);
        assert_eq!(a.join().unwrap(), Some([1.5, 3.0]));
        assert_eq!(b.join().unwrap(), Some([1.5, 3.0]));
        assert_eq!(count(&asked), 1, "a second first look waits for the one request");
        drop(api);
        let _ = std::fs::remove_dir_all(dir);
    }
}
