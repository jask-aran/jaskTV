//! Talking to the jaskTV server: JSON from /api and image bytes from /img. Natively a small pool of threads does the
//! requests (blocking HTTP, nothing on the UI thread); in the browser, `fetch`. Either way the answer lands in the
//! app's state through its `AppHandle`.

use rune::{AppHandle, Tx};
use serde::de::DeserializeOwned;

use crate::State;

/// The core this app talks to, set once at start (`start`).
#[cfg(not(target_arch = "wasm32"))]
static BASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// A server entered by hand (welcome / Settings): its address with the access secret as core's /s/<secret>
/// prefix, so every request is authorised without headers. Overrides the started core when set.
static MANUAL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn set_manual(base: String, secret: String) {
    let base = base.trim().trim_end_matches('/').to_string();
    let secret = secret.trim();
    let composed = if base.is_empty() { String::new() }
        else if secret.is_empty() || base.contains("/s/") { base }
        else { format!("{base}/s/{secret}") };
    *MANUAL.lock().unwrap() = (!composed.is_empty()).then_some(composed);
}

pub fn clear_manual() { *MANUAL.lock().unwrap() = None; }

#[cfg(engine)]
static EMBEDDED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

#[cfg(engine)]
pub fn embedded() -> bool { EMBEDDED.get().is_some() }

/// The account server a fresh embedded core joins (the home core's, until accounts move).
#[cfg(not(target_arch = "wasm32"))]
const ACCOUNT_SERVER: &str = "https://jasktv-account-staging.jaskarann-singhh.workers.dev";

/// Natively, starts the core this app talks to: `JASKTV_SERVER` when set (a core elsewhere), else core embedded in
/// this app, with its data in %APPDATA%\jaskTV\core, so the app works with no server anywhere. A core that isn't
/// signed in to the account opens its setup page in the browser.
#[cfg(not(target_arch = "wasm32"))]
pub fn start() {
    if BASE.get().is_some() { return; }
    let _ = rustls::crypto::ring::default_provider().install_default();
    let base = match std::env::var("JASKTV_SERVER") {
        Ok(s) if !s.trim().is_empty() => s.trim().trim_end_matches('/').to_string(),
        _ => {
            #[cfg(not(target_os = "android"))]
            let dir = std::env::var_os("APPDATA").map(std::path::PathBuf::from).unwrap_or_else(|| ".".into()).join("jaskTV").join("core");
            // Android: the app's private files folder (/data/data/<package>/files/core).
            #[cfg(target_os = "android")]
            let dir = rune::android::files_dir().unwrap_or_else(|| ".".into()).join("core");
            let config = dir.join("jasktv-core.json");
            if !config.exists() {
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::write(&config, format!("{{\n  \"account_server\": \"{ACCOUNT_SERVER}\"\n}}\n"));
            }
            match jasktv_core::embedded(dir) {
                Ok(url) => {
                    #[cfg(engine)]
                    let _ = EMBEDDED.set(());
                    eprintln!("jasktv: core running in this app at {url}"); url }
                Err(e) => { eprintln!("jasktv: couldn't start core in this app ({e}); using the one on this PC"); "http://127.0.0.1:7000".into() }
            }
        }
    };
    let _ = BASE.set(base);
}

/// The core's address. Natively the one `start` chose; in the browser, the page's own origin (core serves the web
/// client).
pub fn base() -> String {
    if let Some(m) = MANUAL.lock().unwrap().clone() { return m; }
    #[cfg(not(target_arch = "wasm32"))]
    { BASE.get().cloned().unwrap_or_else(|| "http://127.0.0.1:7000".into()) }
    #[cfg(target_arch = "wasm32")]
    { String::new() }
}

/// A server path or an absolute URL, as a full URL.
pub fn url(path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") { path.to_string() } else { format!("{}{}", base(), path) }
}

/// A TMDB image through the server's cache, at `size` ("w342", "w780", "original"). Other URLs stay as they are.
pub fn image(src: &str, size: &str) -> String {
    let path = if let Some(rest) = src.strip_prefix("https://image.tmdb.org") { rest.to_string() }
        else if src.starts_with('/') && !src.starts_with("/img/") && !src.starts_with("/media/") { format!("/t/p/w500{src}") }
        else { return url(src) };
    // "/t/p/w500/abc.jpg" → "/t/p/<size>/abc.jpg"
    let mut parts = path.splitn(5, '/').collect::<Vec<_>>();
    if parts.len() == 5 && parts[1] == "t" && parts[2] == "p" { parts[3] = size; }
    url(&format!("/img{}", parts.join("/")))
}

#[cfg(not(target_arch = "wasm32"))]
mod pool {
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Mutex, OnceLock};
    type Job = Box<dyn FnOnce() + Send>;
    static JOBS: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    // New foreground requests take the front. Scroll-ahead work waits at the back.
    type Images = std::collections::VecDeque<(String, bool, Job)>;
    static IMAGES: Mutex<Images> = Mutex::new(Images::new());
    static READY: std::sync::Condvar = std::sync::Condvar::new();

    fn start(threads: usize) -> Mutex<Sender<Job>> {
        let (tx, rx) = channel::<Job>();
        let rx = std::sync::Arc::new(Mutex::new(rx));
        for _ in 0..threads {
            let rx = rx.clone();
            std::thread::spawn(move || loop {
                let job = { let r = rx.lock().unwrap(); r.recv() };
                match job { Ok(job) => job(), Err(_) => break }
            });
        }
        Mutex::new(tx)
    }
    /// API requests: few, small, never queued behind images.
    // Remote presses must arrive in order, even while other workers fetch artwork and titles.
    pub fn post(path: &str, job: Job) {
        static REMOTE: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
        static POSITIONS: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
        if path == "/api/position" {
            let _ = POSITIONS.get_or_init(|| start(1)).lock().unwrap().send(job);
        } else if path.starts_with("/api/devices/") && path.ends_with("/command") {
            let _ = REMOTE.get_or_init(|| start(1)).lock().unwrap().send(job);
        } else { api(job); }
    }

    pub fn api(job: Job) { let _ = JOBS.get_or_init(|| start(4)).lock().unwrap().send(job); }

    pub fn image(url: String, ahead: bool, job: Job) {
        static START: std::sync::Once = std::sync::Once::new();
        START.call_once(|| {
            for _ in 0..8 {
                std::thread::spawn(|| loop {
                    let job = {
                        let mut q = IMAGES.lock().unwrap();
                        while q.is_empty() { q = READY.wait(q).unwrap(); }
                        q.pop_front().unwrap().2
                    };
                    job();
                });
            }
        });
        let mut q = IMAGES.lock().unwrap();
        if ahead { q.push_back((url, true, job)); } else { q.push_front((url, false, job)); }
        READY.notify_one();
    }

    pub fn promote(url: &str) {
        let mut q = IMAGES.lock().unwrap();
        if let Some(i) = q.iter().position(|(key, ahead, _)| *ahead && key == url) {
            let (key, _, job) = q.remove(i).unwrap();
            q.push_front((key, false, job));
        }
    }

    // Bounded, ordered background queue for the fingerprint tap's full-buffer work (gzip + FFT):
    // a single worker runs jobs FIFO, so a segment flushed on a seek/stop is always sent before
    // the next generation's, and nothing heavy runs on the UI poll. Jobs are grouped by
    // (kind, media key, offset); a queued job is replaced only by a longer snapshot of the same
    // group. Core merges coverage across offsets, and a failed send can be retried. `final_` jobs (seek/stop flush,
    // completed segments) displace the oldest queued partial when full; partials are dropped.
    pub struct BgJob { group: String, len: usize, final_: bool, work: Box<dyn FnOnce() + Send> }
    static BG_QUEUE: Mutex<std::collections::VecDeque<BgJob>> = Mutex::new(std::collections::VecDeque::new());
    static BG_READY: std::sync::Condvar = std::sync::Condvar::new();
    static BG_START: std::sync::Once = std::sync::Once::new();
    const BG_MAX_PENDING: usize = 8;

    /// Submits `work` to the tap queue. True when the job was queued or an equal/longer snapshot
    /// of its group was already submitted (callers may mark their segment sent); false only when
    /// a partial was dropped because the queue is full.
    pub fn background(group: String, len: usize, final_: bool, work: Box<dyn FnOnce() + Send>) -> bool {
        BG_START.call_once(|| {
            std::thread::Builder::new().name("jasktv-tap".into()).spawn(|| loop {
                let job = {
                    let mut q = BG_QUEUE.lock().unwrap();
                    while q.is_empty() { q = BG_READY.wait(q).unwrap(); }
                    q.pop_front().unwrap()
                };
                (job.work)();
            }).ok();
        });
        let mut q = BG_QUEUE.lock().unwrap();
        if let Some(i) = q.iter().position(|j| j.group == group) {
            if q[i].len >= len { return true; }
            q.remove(i);
        }
        if q.len() >= BG_MAX_PENDING {
            if !final_ { return false; }
            let idx = q.iter().position(|j| !j.final_).unwrap_or(0);
            q.remove(idx);
        }
        q.push_back(BgJob { group, len, final_, work });
        BG_READY.notify_one();
        true
    }

    pub fn agent() -> &'static ureq::Agent {
        static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
        AGENT.get_or_init(|| ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(30))).build().into())
    }
}

/// Runs `work` on the tap queue (see `pool::background`): bounded, FIFO, one worker. In the
/// browser there is no tap (engine builds only), so jobs are dropped.
#[cfg(not(target_arch = "wasm32"))]
pub fn background(group: String, len: usize, final_: bool, work: impl FnOnce() + Send + 'static) -> bool {
    pool::background(group, len, final_, Box::new(work))
}

#[cfg(target_arch = "wasm32")]
pub fn background(_group: String, _len: usize, _final_: bool, _work: impl FnOnce() + Send + 'static) -> bool { false }

/// GETs `path` from the server and hands the parsed answer to `apply` on the UI thread.
pub fn get<T: DeserializeOwned + Send + 'static>(handle: &AppHandle<State>, path: &str,
    apply: impl FnOnce(&mut State, Result<T, String>, &mut Tx) + Send + 'static) {
    let target = url(path);
    let handle = handle.clone();
    #[cfg(not(target_arch = "wasm32"))]
    pool::api(Box::new(move || {
        let result = pool::agent().get(&target).call().map_err(|e| e.to_string())
            .and_then(|mut r| r.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| e.to_string()))
            .and_then(|b| serde_json::from_slice::<T>(&b).map_err(|e| e.to_string()));
        handle.update(move |s, tx| apply(s, result, tx));
    }));
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let result = web::fetch_bytes(&target, None).await.and_then(|b| serde_json::from_slice::<T>(&b).map_err(|e| e.to_string()));
        handle.update(move |s, tx| apply(s, result, tx));
    });
}

/// POSTs raw (already-encoded) bytes to `path`; the answer is ignored.
#[cfg(not(target_arch = "wasm32"))]
pub fn post_bytes(path: &str, body: Vec<u8>) {
    let target = url(path);
    pool::post(path, Box::new(move || { let _ = pool::agent().post(&target).header("Content-Encoding", "gzip").send(body.as_slice()); }));
}

#[cfg(target_arch = "wasm32")]
pub fn post_bytes(_path: &str, _body: Vec<u8>) {}

/// Only called from the tap worker. Keep compression and delivery on the same bounded queue,
/// and retry a transient rejection once without flooding the general API pool.
#[cfg(engine)]
pub fn post_tap(path: &str, body: &[u8], gzip: bool) {
    let target = url(path);
    for attempt in 0..2 {
        let request = pool::agent().post(&target);
        let result = if gzip { request.header("Content-Encoding", "gzip").send(body) }
            else { request.header("Content-Type", "text/plain").send(body) };
        if result.is_ok() { return; }
        if attempt == 0 { std::thread::sleep(std::time::Duration::from_secs(1)); }
    }
    eprintln!("jasktv: tap upload failed after retry");
}

/// POSTs a JSON body to `path`; the answer is ignored.
pub fn post(path: &str, body: String) {
    let target = url(path);
    #[cfg(not(target_arch = "wasm32"))]
    pool::post(path, Box::new(move || { let _ = pool::agent().post(&target).header("Content-Type", "text/plain").send(body.as_bytes()); }));
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move { let _ = web::fetch_bytes(&target, Some(body)).await; });
}

/// POSTs a JSON body to `path` and hands the JSON answer to `apply` (Err when it fails or answers an error).
pub fn post_then(handle: &AppHandle<State>, path: &str, body: String,
    apply: impl FnOnce(&mut State, Result<serde_json::Value, String>, &mut Tx) + Send + 'static) {
    let target = url(path);
    let handle = handle.clone();
    #[cfg(not(target_arch = "wasm32"))]
    pool::post(path, Box::new(move || {
        let result = pool::agent().post(&target).header("Content-Type", "text/plain").send(body.as_bytes()).map_err(|e| e.to_string())
            .and_then(|mut r| r.body_mut().read_to_vec().map_err(|e| e.to_string()))
            .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()));
        handle.update(move |s, tx| apply(s, result, tx));
    }));
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let result = web::fetch_bytes(&target, Some(body)).await.and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()));
        handle.update(move |s, tx| apply(s, result, tx));
    });
}

/// Any bytes from the server (natively on the image threads; in the browser with fetch).
pub fn bytes(handle: &AppHandle<State>, target: String, apply: impl FnOnce(&mut State, Option<Vec<u8>>) + Send + 'static) {
    #[cfg(not(target_arch = "wasm32"))]
    image_bytes(handle, target, false, apply);
    #[cfg(target_arch = "wasm32")]
    {
        let handle = handle.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let bytes = web::fetch_bytes(&target, None).await.ok();
            handle.update(move |s, _| apply(s, bytes));
        });
    }
}

/// Image bytes (natively; the browser loads images itself through `ImageCache::url`).
#[cfg(not(target_arch = "wasm32"))]
pub fn image_bytes(handle: &AppHandle<State>, target: String, ahead: bool, apply: impl FnOnce(&mut State, Option<Vec<u8>>) + Send + 'static) {
    let handle = handle.clone();
    pool::image(target.clone(), ahead, Box::new(move || {
        let bytes = pool::agent().get(&target).call().ok()
            .and_then(|mut r| r.body_mut().with_config().limit(16 << 20).read_to_vec().ok());
        arrived(&handle, Box::new(move |s: &mut State| apply(s, bytes)));
    }));
}

/// Images that arrived and wait to be applied together. Each one waking the window on its own drew an extra frame
/// out of step with the display (about 20 a second while flinging past new rows), and each of those made the next
/// refresh miss; applied in batches at most every 50 ms, a fling stays on the display's clock.
#[cfg(not(target_arch = "wasm32"))]
type Arrival = Box<dyn FnOnce(&mut State) + Send>;
#[cfg(not(target_arch = "wasm32"))]
static ARRIVED: std::sync::Mutex<Vec<Arrival>> = std::sync::Mutex::new(Vec::new());

#[cfg(not(target_arch = "wasm32"))]
fn arrived(handle: &AppHandle<State>, apply: Arrival) {
    let first = { let mut q = ARRIVED.lock().unwrap(); q.push(apply); q.len() == 1 };
    if !first { return; }
    // The first of a batch waits out the window, then applies everything that came meanwhile in one update.
    std::thread::sleep(std::time::Duration::from_millis(50));
    let handle = handle.clone();
    handle.update(move |s, tx| {
        tx.animated();
        let batch = std::mem::take(&mut *ARRIVED.lock().unwrap());
        for apply in batch { apply(s); }
    });
}

#[cfg(target_arch = "wasm32")]
mod web {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    pub async fn fetch_bytes(url: &str, body: Option<String>) -> Result<Vec<u8>, String> {
        let window = web_sys::window().ok_or("no window")?;
        let init = web_sys::RequestInit::new();
        if let Some(b) = body {
            init.set_method("POST");
            init.set_body(&wasm_bindgen::JsValue::from_str(&b));
        }
        let resp: web_sys::Response = JsFuture::from(window.fetch_with_str_and_init(url, &init)).await
            .map_err(|e| format!("{e:?}"))?.dyn_into().map_err(|_| "bad response".to_string())?;
        if !resp.ok() { return Err(format!("HTTP {}", resp.status())); }
        let buf = JsFuture::from(resp.array_buffer().map_err(|e| format!("{e:?}"))?).await.map_err(|e| format!("{e:?}"))?;
        Ok(js_sys::Uint8Array::new(&buf).to_vec())
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use pool::promote;
