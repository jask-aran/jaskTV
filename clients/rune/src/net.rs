//! Talking to the zedTV server: JSON from /api and image bytes from /img. Natively a small pool of threads does the
//! requests (blocking HTTP, nothing on the UI thread); in the browser, `fetch`. Either way the answer lands in the
//! app's state through its `AppHandle`.

use std::sync::atomic::{AtomicUsize, Ordering};

use rune::{AppHandle, Tx};
use serde::de::DeserializeOwned;

use crate::State;

/// The core this app talks to, set once at start (`start`).
#[cfg(not(target_arch = "wasm32"))]
static BASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Serialises `start` so two callers racing a (re)created activity cannot both pass the `BASE`
/// check below and start the embedded core twice — the loser would be handed the dead
/// `127.0.0.1:7000` fallback instead of the embedded core's real (random) port.
#[cfg(not(target_arch = "wasm32"))]
static START_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A server entered by hand (welcome / Settings): its address with the access secret as core's /s/<secret>
/// prefix, so every request is authorised without headers. Overrides the started core when set.
static MANUAL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The manual address as core's `/s/<secret>` form, or none when blank.
fn compose_manual(base: &str, secret: &str) -> Option<String> {
    let base = base.trim().trim_end_matches('/');
    let secret = secret.trim();
    if base.is_empty() { None }
    else if secret.is_empty() || base.contains("/s/") { Some(base.to_string()) }
    else { Some(format!("{base}/s/{secret}")) }
}

#[cfg(test)]
thread_local! { static THREAD_MANUAL: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }

/// The manual address for the current thread in tests, so tests running side by side don't change each other's cards.
fn manual() -> Option<String> {
    #[cfg(test)]
    if let Some(m) = THREAD_MANUAL.with(|m| m.borrow().clone()) { return Some(m); }
    MANUAL.lock().unwrap().clone()
}

pub fn set_manual(base: String, secret: String) {
    #[cfg(test)]
    { set_manual_here(base, secret); }
    #[cfg(not(test))]
    {
        *MANUAL.lock().unwrap() = compose_manual(&base, &secret);
        *REFUSED.lock().unwrap() = None;
    }
}

/// Sets this test thread's server address and clears its refusal note only; another test thread keeps its own.
#[cfg(test)]
pub(crate) fn set_manual_here(base: String, secret: String) {
    THREAD_MANUAL.with(|m| *m.borrow_mut() = compose_manual(&base, &secret));
    THREAD_REFUSED.with(|r| *r.borrow_mut() = None);
}

pub fn clear_manual() {
    #[cfg(test)]
    { clear_manual_here(); }
    #[cfg(not(test))]
    {
        *MANUAL.lock().unwrap() = None;
        *REFUSED.lock().unwrap() = None;
    }
}

/// Clears this test thread's server address and refusal note only; another test thread keeps its own.
#[cfg(test)]
pub(crate) fn clear_manual_here() {
    THREAD_MANUAL.with(|m| *m.borrow_mut() = None);
    THREAD_REFUSED.with(|r| *r.borrow_mut() = None);
}

#[cfg(test)]
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serialises tests that change the hand-entered server; the overrides themselves are per thread.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
thread_local! { static SKIPS_PATHS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) }; }

/// The `/api/skips` paths asked for since the last call, in order.
#[cfg(test)]
pub(crate) fn take_skips_paths() -> Vec<String> {
    SKIPS_PATHS.with(|p| std::mem::take(&mut *p.borrow_mut()))
}

/// The server entered by hand answers, but turns the secret entered with it down.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    /// Its address, without the secret.
    pub server: String,
    /// Since when, in unix ms.
    pub since: i64,
}

/// The app's refusal note; in tests each thread keeps its own so tests changing their server side by side don't wipe another's.
#[cfg(not(test))]
static REFUSED: std::sync::Mutex<Option<Refused>> = std::sync::Mutex::new(None);

#[cfg(test)]
thread_local! { static THREAD_REFUSED: std::cell::RefCell<Option<Refused>> = const { std::cell::RefCell::new(None) }; }

/// Whether the server entered by hand no longer takes its secret (it was changed there, or typed wrong). None: it does,
/// it can't be reached, or there is none. Known from the requests the app makes anyway; an accepted one clears it.
pub fn refused() -> Option<Refused> {
    #[cfg(test)]
    { THREAD_REFUSED.with(|r| r.borrow().clone()) }
    #[cfg(not(test))]
    { REFUSED.lock().unwrap().clone() }
}

/// Changes the refusal note where it lives: this test thread's, or the app's shared one.
fn change_refused(f: impl FnOnce(&mut Option<Refused>)) {
    #[cfg(test)]
    { THREAD_REFUSED.with(|r| f(&mut r.borrow_mut())); }
    #[cfg(not(test))]
    { f(&mut REFUSED.lock().unwrap()); }
}

/// Unix time in ms. A browser has no system clock but its own.
pub fn wall_ms() -> i64 {
    #[cfg(not(target_arch = "wasm32"))]
    { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64 }
    #[cfg(target_arch = "wasm32")]
    { js_sys::Date::now() as i64 }
}

/// Takes note of how a request to `target` was answered: `status` 401, or None when it went well. A server's only
/// other 401 is for a wrong pairing code.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn note_answer(target: &str, status: Option<u16>) {
    if !matches!(status, None | Some(401)) || target.contains("/pair") { return; }
    // Asked first: this runs for every request, and most apps have no server entered.
    let Some(base) = manual() else { return };
    // "/s/…" must follow the address whole: an answer to an address used before says nothing about this one.
    if !target.strip_prefix(base.as_str()).is_some_and(|rest| rest.starts_with('/')) { return; }
    // Anyone may ask for these: that they were answered doesn't mean the secret was taken.
    let open = target[base.len()..].split('?').next().is_some_and(|p| p == "/health");
    change_refused(|refused| match status {
        Some(_) if refused.is_none() => *refused = Some(Refused { server: without_token(&base).to_string(), since: wall_ms() }),
        None if !open => *refused = None,
        _ => {}
    });
}

/// Temporary Phase-2 diagnostic workload counters (remove with the stages): proof of what
/// the staged launches actually did, so a memory snapshot is never trusted blindly. They
/// only move while `stage() != 'h'` (the `note_*` guards check the cached stage first, so
/// stock launches do no counting work), are relaxed atomics bumped from pool/UI threads,
/// and hold counts/byte totals only — never URLs or secrets. Stage D reads the image
/// counters, stage E the API ones; F/G are proven by the stage lines in `start` below and
/// in core. Responses count only bodies actually read (a failed request shows as a
/// request with no response); fire-and-forget posts count as requests only.
static STAGE_IMAGE_REQUESTS: AtomicUsize = AtomicUsize::new(0);
static STAGE_IMAGE_LOADS: AtomicUsize = AtomicUsize::new(0);
static STAGE_IMAGE_BYTES: AtomicUsize = AtomicUsize::new(0);
static STAGE_API_REQUESTS: AtomicUsize = AtomicUsize::new(0);
static STAGE_API_RESPONSES: AtomicUsize = AtomicUsize::new(0);
static STAGE_API_BYTES: AtomicUsize = AtomicUsize::new(0);

#[allow(dead_code)] // image loads are native-only (the browser loads images itself)
fn note_image_request() {
    if crate::stage() != 'h' { STAGE_IMAGE_REQUESTS.fetch_add(1, Ordering::Relaxed); }
}

#[allow(dead_code)]
fn note_image_loaded(bytes: usize) {
    if crate::stage() != 'h' {
        STAGE_IMAGE_LOADS.fetch_add(1, Ordering::Relaxed);
        STAGE_IMAGE_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

fn note_api_request() {
    if crate::stage() != 'h' { STAGE_API_REQUESTS.fetch_add(1, Ordering::Relaxed); }
}

fn note_api_response(bytes: usize) {
    if crate::stage() != 'h' {
        STAGE_API_RESPONSES.fetch_add(1, Ordering::Relaxed);
        STAGE_API_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// Stage D/E only: every 5 s, log the workload totals if they changed since the last
/// line (so a settled D/E proves its final totals once, then goes quiet). One sleeping
/// thread for the diagnostic launch's lifetime; spawned once from `start`.
#[cfg(not(target_arch = "wasm32"))]
fn spawn_stage_workload_reporter(st: char) {
    if !matches!(st, 'd' | 'e') { return; }
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        std::thread::spawn(move || {
            let mut last = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
            loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                let cur = (
                    STAGE_IMAGE_REQUESTS.load(Ordering::Relaxed),
                    STAGE_IMAGE_LOADS.load(Ordering::Relaxed),
                    STAGE_IMAGE_BYTES.load(Ordering::Relaxed),
                    STAGE_API_REQUESTS.load(Ordering::Relaxed),
                    STAGE_API_RESPONSES.load(Ordering::Relaxed),
                    STAGE_API_BYTES.load(Ordering::Relaxed),
                );
                if cur == last { continue; }
                last = cur;
                if st == 'd' {
                    eprintln!("jasktv: stage d workload images={} loads={} bytes={}", cur.0, cur.1, cur.2);
                } else {
                    eprintln!("jasktv: stage e workload api_requests={} api_responses={} api_bytes={}", cur.3, cur.4, cur.5);
                }
            }
        });
    });
}

#[cfg(engine)]
static EMBEDDED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

#[cfg(engine)]
pub fn embedded() -> bool { EMBEDDED.get().is_some() }

/// The embedded core's data folder, so startup can read saved page views without waiting for
/// core's HTTP server (which does provider/matcher setup first).
#[cfg(not(target_arch = "wasm32"))]
static EMBEDDED_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Read a saved page first view directly from the embedded core's cache. None when talking to
/// an external server, the browser, or a manual server address.
pub fn cached_view(key: &str) -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if manual().is_some() { return None; }
        jasktv_core::cached_view(EMBEDDED_DIR.get()?, key)
    }
    #[cfg(target_arch = "wasm32")]
    { let _ = key; None }
}

/// The core-relative path of an `/img/...` target, if the URL names one. Core checks the path
/// and the running core does the bookkeeping; a miss returns None so the caller asks the server.
#[cfg(all(not(target_arch = "wasm32"), any(engine, test)))]
fn embedded_image_with(
    target: &str,
    priority: ImagePriority,
    read: impl FnOnce(&str, jasktv_core::Priority) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    let path = target.split('#').next()?.split("/img/").nth(1)?;
    let priority = if priority.foreground() {
        jasktv_core::Priority::Foreground
    } else {
        jasktv_core::Priority::Speculative
    };
    read(path, priority)
}

/// Reads a cached image from the embedded core itself so artwork needs no loopback request. Only
/// when this app's own core answers; core records the hit and touches old file times for pruning.
/// A cache miss falls through to the HTTP request.
#[cfg(all(engine, not(target_arch = "wasm32")))]
fn embedded_image(target: &str, priority: ImagePriority) -> Option<Vec<u8>> {
    if !embedded() || manual().is_some() { return None; }
    embedded_image_with(target, priority, jasktv_core::cached_image)
}

/// The account server's page by its short name, for typing: where a TV's code goes, and where an account is made.
/// The app's own address. The account server says the name it was asked by, which can be an older one.
pub const SITE: &str = "zedtv.jask-aran.com";
pub const SET_UP_AT: &str = "zedtv.jask-aran.com/pair";
pub const SIGN_UP_AT: &str = "zedtv.jask-aran.com/join";

/// The account server a fresh embedded core joins (the home core's, until accounts move).
#[cfg(not(target_arch = "wasm32"))]
const ACCOUNT_SERVER: &str = "https://jasktv-account-staging.jaskarann-singhh.workers.dev";

/// What this launch forces sharing to, if anything: JASKTV_SHARE forces it on, and any other JASKTV_ variable starts a
/// scratch copy whose sharing stays off.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
pub fn share_override() -> Option<bool> {
    if std::env::var_os("JASKTV_SHARE").is_some() { Some(true) } else if std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("JASKTV_")) { Some(false) } else { None }
}

/// Whether other devices may use this app as their server: as a launch override says when one is present, else as chosen.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
pub fn shares(chosen: bool) -> bool { shares_with(chosen, share_override()) }

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
pub fn shares_with(chosen: bool, forced: Option<bool>) -> bool { forced.unwrap_or(chosen) }

/// Sends the effective sharing choice (a launch override wins over the saved choice) to the embedded core.
#[cfg(all(not(any(target_arch = "wasm32", target_os = "android")), any(windows, target_os = "macos", feature = "mpv", test)))]
pub fn apply_share(chosen: bool, forced: Option<bool>) -> bool {
    let on = shares_with(chosen, forced);
    jasktv_core::share(on);
    #[cfg(test)]
    LAST_SHARE.with(|last| last.set(Some(on)));
    #[cfg(test)]
    LAST_FORCED.with(|last| last.set(Some(forced)));
    on
}

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "android"))))]
thread_local! {
    static LAST_SHARE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static LAST_FORCED: std::cell::Cell<Option<Option<bool>>> = const { std::cell::Cell::new(None) };
}
#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "android"))))]
pub(crate) fn last_share() -> Option<bool> { LAST_SHARE.with(|last| last.get()) }
#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "android"))))]
pub(crate) fn last_forced() -> Option<Option<bool>> { LAST_FORCED.with(|last| last.get()) }

/// The embedded core's data folder: `JASKTV_CORE_DIR` when non-empty (a scratch profile for the
/// diagnostic stages; on Android also `debug.jasktv.coredir`), else %APPDATA%\jaskTV\core on
/// desktop / the app's private files folder on Android. Minimal validation: trimmed, non-empty.
#[cfg(not(target_arch = "wasm32"))]
fn embedded_dir() -> std::path::PathBuf {
    if let Ok(v) = std::env::var("JASKTV_CORE_DIR") {
        let v = v.trim();
        if !v.is_empty() { return std::path::PathBuf::from(v); }
    }
    #[cfg(target_os = "android")]
    {
        if let Some(v) = crate::android::system_property("debug.jasktv.coredir") {
            return std::path::PathBuf::from(v);
        }
    }
    #[cfg(not(target_os = "android"))]
    let dir = std::env::var_os("APPDATA").map(std::path::PathBuf::from).unwrap_or_else(|| ".".into()).join("jaskTV").join("core");
    #[cfg(target_os = "android")]
    let dir = rune::android::files_dir().unwrap_or_else(|| ".".into()).join("core");
    dir
}

/// Natively, starts the core this app talks to: `JASKTV_SERVER` when set (a core elsewhere), else core embedded in
/// this app, with its data in %APPDATA%\jaskTV\core, so the app works with no server anywhere. A core that isn't
/// signed in to the account opens its setup page in the browser.
/// Diagnostic stages (temporary): F/G always embed (the core is what is measured; `JASKTV_SERVER`
/// ignored), E never embeds (`JASKTV_SERVER` or the dead `127.0.0.1:9`), A-D never reach here in
/// practice (D calls this for its `/img` proxy base only). Stock `h` is unchanged.
#[cfg(not(target_arch = "wasm32"))]
pub fn start() {
    let _guard = START_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if BASE.get().is_some() { return; }
    let _ = rustls::crypto::ring::default_provider().install_default();
    let st = crate::stage();
    let server_env = if matches!(st, 'f' | 'g') { None } else {
        match std::env::var("JASKTV_SERVER") {
            Ok(s) if !s.trim().is_empty() => Some(s),
            _ => {
                #[cfg(target_os = "android")]
                let v = crate::android::system_property("debug.jasktv.server");
                #[cfg(not(target_os = "android"))]
                let v: Option<String> = None;
                v
            }
        }
    };
    let base = match server_env {
        Some(s) => s.trim().trim_end_matches('/').to_string(),
        None if matches!(st, 'a' | 'b' | 'c' | 'd' | 'e') => "http://127.0.0.1:9".to_string(),
        None => {
            #[cfg(target_os = "android")]
            crate::android::identify_client();
            let dir = embedded_dir();
            let config = dir.join("jasktv-core.json");
            // Seed the account server when the config doesn't carry one: missing, empty (a
            // zero-byte file is a seed write an earlier crash interrupted — the old in-place
            // `fs::write` truncated first, wrote second, and `exists()` alone would then skip
            // the seed forever), invalid JSON, or a JSON object with no non-empty
            // `account_server`. An existing object keeps all its other keys and just gains
            // `account_server`; anything unusable gets the plain seed. The contents are never
            // logged (the config may hold secrets). Write a temp beside it and rename over,
            // so a crash mid-write leaves the old file (or nothing), never a truncated one.
            let fresh_seed = format!("{{\n  \"account_server\": \"{ACCOUNT_SERVER}\"\n}}\n");
            let seed_text = match std::fs::read_to_string(&config) {
                Ok(text) if !text.trim().is_empty() => match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(serde_json::Value::Object(mut obj)) => {
                        let has_server = obj.get("account_server").and_then(serde_json::Value::as_str).is_some_and(|s| !s.trim().is_empty());
                        if has_server { None } else {
                            obj.insert("account_server".to_string(), serde_json::Value::String(ACCOUNT_SERVER.to_string()));
                            serde_json::to_string_pretty(&serde_json::Value::Object(obj)).ok().map(|s| format!("{s}\n"))
                        }
                    }
                    _ => Some(fresh_seed),
                },
                _ => Some(fresh_seed),
            };
            if let Some(seed) = seed_text {
                let _ = std::fs::create_dir_all(&dir);
                let tmp = dir.join("jasktv-core.json.tmp");
                use std::io::Write;
                if let Ok(mut f) = std::fs::File::create(&tmp) {
                    if f.write_all(seed.as_bytes()).is_ok() {
                        let _ = f.sync_all();
                        drop(f);
                        let _ = std::fs::rename(&tmp, &config);
                    }
                }
            }
            // Diagnostic stages: hand this client's resolved stage to the embedded core
            // before it starts, so a stage that came from Android's `debug.jasktv.stage`
            // property (invisible to core's env read) still suppresses/warms the core
            // exactly as the client is staged. A non-stock client stage is authoritative
            // for its own embedded core; stock `h` passes nothing, preserving env-only
            // launches (`JASKTV_CORE_STAGE`) and the stock default. Stage D never reaches
            // this branch (it takes the dead-server path above unless `JASKTV_SERVER` is
            // set), so its behaviour is unchanged.
            if st != 'h' { jasktv_core::set_stage(st); }
            if st != 'h' || jasktv_core::stage() != 'h' {
                eprintln!("jasktv: stage {st} diagnostic embedded launch (core stage {})", jasktv_core::stage());
            }
            #[cfg(windows)]
            { jasktv_core::set_sound_maker(crate::tv_sound::Library); jasktv_core::offer_screens();
              crate::tray::listen(crate::prefs::Prefs::load().notify); }
            #[cfg(target_os = "android")]
            { jasktv_core::set_sound_maker(crate::tv_sound::Codecs); jasktv_core::on_feeding(crate::android::feeding);
              crate::notices::listen(crate::prefs::Prefs::load().notify); }
            // A browser can be given a film from a Mac and a Linux computer as well.
            #[cfg(not(any(windows, target_os = "android")))]
            jasktv_core::offer_screens();
            // What the player hands to a TV or a browser is read on over the connection it has.
            jasktv_core::on_film(|key| crate::film::handed(key).map(|f| std::sync::Arc::new(f) as std::sync::Arc<dyn jasktv_core::FilmReader>));
            #[cfg(not(target_os = "android"))]
            jasktv_core::share(shares(crate::prefs::Prefs::load().share));
            match jasktv_core::embedded(dir.clone()) {
                Ok(url) => {
                    #[cfg(engine)]
                    let _ = EMBEDDED.set(());
                    #[cfg(not(target_arch = "wasm32"))]
                    let _ = EMBEDDED_DIR.set(dir);
                    // The address carries this launch's token: never in the log.
                    eprintln!("jasktv: core running in this app at {}", without_token(&url)); url }
                Err(e) => { eprintln!("jasktv: couldn't start core in this app ({e}); using the one on this PC"); "http://127.0.0.1:7000".into() }
            }
        }
    };
    let _ = BASE.set(base);
    spawn_stage_workload_reporter(st);
}

/// The core's address. Natively the one `start` chose; in the browser, the page's own origin (core serves the web
/// client).
pub fn base() -> String {
    if let Some(m) = manual() { return m; }
    #[cfg(not(target_arch = "wasm32"))]
    { BASE.get().cloned().unwrap_or_else(|| "http://127.0.0.1:7000".into()) }
    #[cfg(target_arch = "wasm32")]
    { String::new() }
}

/// A core address without the token or secret in it, for the log and the screen.
fn without_token(base: &str) -> &str { base.split("/s/").next().unwrap_or(base) }

/// The core's address to show a person.
pub fn shown_base() -> String { without_token(&base()).to_string() }

/// A root-relative address core answered with, as a full URL. Core puts the asker's token on its own ("/s/<token>/media/…");
/// an older server doesn't, so then it goes after the whole base.
pub fn located(path: &str) -> String {
    let base = base();
    if path.starts_with("/s/") { format!("{}{path}", without_token(&base)) } else { format!("{base}{path}") }
}

/// A server path or an absolute URL, as a full URL.
pub fn url(path: &str) -> String {
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    if let Some(p) = path.strip_prefix("/img/") { return crate::demo::picture(p); }
    if path.starts_with("http://") || path.starts_with("https://") { path.to_string() } else { format!("{}{}", base(), path) }
}

/// The TMDB size to actually fetch for `size`, capped centrally here so every call site (and
/// therefore every cache key) agrees: the same source and size always produce the same URL on
/// a platform. Only "original" is capped, and only on Android (Fire TV/phone show backdrops at
/// most ~1280–1920 wide; the hero already asks for w1280 and cards for w780, so "original" only
/// bought a much larger download and cache entry). Off Android, "original" stays: TMDB has no
/// preset between w1280 and original (no w1920), so capping would drop desktop backdrops below
/// the 1920–2560 they are shown at. Every other size, and non-TMDB URLs (returned before this
/// is consulted), are unchanged.
fn capped_tmdb_size(size: &str) -> &str {
    if cfg!(target_os = "android") && size == "original" { "w1280" } else { size }
}

/// A TMDB image through the server's cache, at `size` ("w342", "w780", "original"). Other URLs stay as they are.
pub fn image(src: &str, size: &str) -> String {
    let path = if let Some(rest) = src.strip_prefix("https://image.tmdb.org") { rest.to_string() }
        else if src.starts_with('/') && !src.starts_with("/img/") && !src.starts_with("/media/") { format!("/t/p/w500{src}") }
        else { return url(src) };
    // "/t/p/w500/abc.jpg" → "/t/p/<size>/abc.jpg"
    let mut parts = path.splitn(5, '/').collect::<Vec<_>>();
    if parts.len() == 5 && parts[1] == "t" && parts[2] == "p" { parts[3] = capped_tmdb_size(size); }
    url(&format!("/img{}", parts.join("/")))
}

/// Scheduling class of one artwork request. Replaces the old boolean `ahead` flag so the
/// download queue and the completion batcher can order work by what is actually on screen:
/// a focused/hero card first, then visible cards, then nearby lookahead in the scroll
/// direction, then purely speculative prefetch. Ordering is by class, then by enqueue
/// sequence (oldest first within a class), so a stream of newer visible requests can no
/// longer starve an older still-visible one the way the old newest-first foreground deque
/// did. The legacy `ahead: bool` image API maps `true` to [`ImagePriority::Speculative`]
/// and `false` to [`ImagePriority::Visible`]; owners with better hints (the focused or
/// on-screen card) pass [`ImagePriority::Focused`] through `image_prepared` instead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum ImagePriority {
    #[default]
    Speculative = 0,
    Nearby = 1,
    Visible = 2,
    Focused = 3,
}

impl ImagePriority {
    fn from_ahead(ahead: bool) -> Self { if ahead { Self::Speculative } else { Self::Visible } }

    fn from_u8(v: u8) -> Self {
        match v {
            3 => Self::Focused,
            2 => Self::Visible,
            1 => Self::Nearby,
            _ => Self::Speculative,
        }
    }

    fn foreground(self) -> bool { self >= Self::Visible }
}

/// Live scheduler state for one queued-or-downloading image request, shared between the
/// queued job, the worker running it, and `promote`: a promotion rewrites the priority
/// here, and the worker reads the *current* value when the download completes, so a
/// speculative download that became visible mid-flight is reported (and batched) as
/// foreground instead of keeping the speculative timing it was enqueued with. The route
/// generation is fixed at enqueue; a completion whose generation no longer matches the
/// pool's current generation is obsolete and dropped before it reaches the UI.
pub struct RequestState {
    priority: std::sync::atomic::AtomicU8,
    generation: u64,
    slot_held: std::sync::atomic::AtomicBool,
}

impl RequestState {
    fn new(priority: ImagePriority, generation: u64) -> Self {
        Self {
            priority: std::sync::atomic::AtomicU8::new(priority as u8),
            generation,
            slot_held: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn priority(&self) -> ImagePriority {
        ImagePriority::from_u8(self.priority.load(Ordering::Relaxed))
    }

    pub fn generation(&self) -> u64 { self.generation }

    /// Raises the priority in place (never lowers it), so the strongest hint any owner
    /// gave — enqueue, re-request, or promotion, queued or already downloading — wins.
    fn upgrade(&self, prio: ImagePriority) {
        let mut cur = self.priority.load(Ordering::Relaxed);
        while (prio as u8) > cur {
            match self.priority.compare_exchange_weak(cur, prio as u8, Ordering::SeqCst, Ordering::Relaxed) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }
}

/// An image whose expensive preparation already happened on the download worker: the
/// `key` is a content hash of the compressed bytes and `bytes` is the one shared
/// conversion to `Arc<[u8]>` the Rune cache needs. The UI thread only hands these to
/// `ImageCache::load_keyed` (see [`PreparedImage::load`]), which hashes just the 32-byte
/// key instead of re-hashing the whole compressed image on the update path.
pub struct PreparedImage {
    pub key: [u8; 32],
    pub bytes: std::sync::Arc<[u8]>,
    /// Decoded to fit a square this many pixels wide (`small`); none: at its own size.
    pub edge: Option<u32>,
}

/// The address of a picture wanted no larger than `edge` pixels: a logo comes 500 wide and is drawn at 40. Small ones share
/// one texture, so a page full of them is a few draws instead of one each. The file fetched is the same.
pub fn small(url: &str, edge: u32) -> String { format!("{url}#{edge}") }

/// Device pixels per point of the window, as the last build had it; until then as many as any screen has.
static SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(4f32.to_bits());
/// Not in tests: they run side by side, and each has a screen of its own.
pub fn set_scale(k: f32) { if !cfg!(test) { SCALE.store(k.to_bits(), Ordering::Relaxed); } }

/// `url`, `comes` pixels at its longest, decoded no larger than it is drawn, `points` at its longest: a poster comes 342 x 513
/// and is drawn at half that, which is a quarter of the memory. On a computer only: a phone draws them larger than they come,
/// and a TV is not tried.
fn drawn_at(url: String, comes: f32, points: f32) -> String {
    let px = (points * f32::from_bits(SCALE.load(Ordering::Relaxed)) / 32.0).ceil() * 32.0;
    if cfg!(any(target_os = "android", target_arch = "wasm32")) || px >= comes || url.contains('#') { return url; }
    small(&url, px as u32)
}

/// A poster on a card, up to 160 points wide.
pub fn poster(src: &str) -> String { drawn_at(image(src, "w342"), 513.0, 240.0) }
/// A wide card's picture, up to 340 points wide.
pub fn wide(src: &str) -> String { drawn_at(image(src, "w780"), 780.0, 340.0) }
/// The picture across the top of a page `w` points wide. TMDB has nothing between 1280 and the original, which is 3840 wide and
/// 44 MB decoded: that is brought down to the window's size, in steps, so that dragging its edge doesn't fetch it over and over.
pub fn hero(src: &str, w: f32) -> String { hero_at(src, w * f32::from_bits(SCALE.load(Ordering::Relaxed))) }
/// The same for a window `px` device pixels wide.
pub fn hero_at(src: &str, px: f32) -> String {
    if cfg!(target_os = "android") || px <= 1400.0 { return image(src, "w1280"); }
    let url = image(src, "original");
    match [1920.0, 2560.0, 3840.0].into_iter().find(|e| px <= *e) {
        Some(e) if !cfg!(target_arch = "wasm32") => small(&url, e as u32),
        _ => url,
    }
}

fn edge_of(url: &str) -> Option<u32> { url.split_once('#').and_then(|(_, e)| e.parse().ok()) }

impl PreparedImage {
    /// Registers this image in `cache` under its precomputed key: O(1) on a cache hit,
    /// and on a miss the bytes convert by Arc clone (no copy) and decode off-thread in
    /// Rune, exactly as `ImageCache::load` would — without the full-image hash here.
    pub fn load(&self, cache: &rune::ImageCache) -> rune::Image {
        if let Some(e) = self.edge { return cache.load_resized(self.bytes.clone(), [e as f32, e as f32], 1.0, rune::SurfaceFit::Fit); }
        cache.load_keyed(self.key, self.bytes.clone())
    }

    /// [`Self::load`] into a handle cards already show (`Images::filling`); `false` when it could not be used.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_into(&self, cache: &rune::ImageCache, pixels: &rune::Pixels) -> (rune::Image, bool) {
        if let Some(e) = self.edge { return cache.load_resized_into(self.bytes.clone(), [e as f32, e as f32], 1.0, rune::SurfaceFit::Fit, pixels); }
        cache.load_keyed_into(self.key, self.bytes.clone(), pixels)
    }
}

/// Stable content key for `PreparedImage`, computed on the download worker. Domain
/// separated (`jasktv-img\0` prefix) so it can never be mistaken for a raw digest of
/// anything else handed to the cache. SHA-256 via the client's existing `sha2`
/// dependency: the hash cost is the same one `ImageCache::load` paid before, moved off
/// the UI thread, and no new dependency is needed for it.
fn image_key(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"jasktv-img\0");
    h.update(bytes);
    h.finalize().into()
}

/// Cheap preflight on the download worker: rejects bodies that are plainly not an image
/// (empty, or a JSON/HTML error page from the server or a dead cache entry) before they
/// can be handed to the Rune cache, where a failed decode would otherwise poison the
/// slot permanently. Anything else passes through to Rune's real decoders.
fn plausible_image(bytes: &[u8]) -> bool {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(bytes.len());
    let rest = &bytes[start..];
    if rest.is_empty() || matches!(rest.first(), Some(b'{') | Some(b'[')) { return false; }
    if rest.first() == Some(&b'<') {
        // Markup is only plausible as SVG/XML; an HTML error page is not an image.
        let head: String = rest.iter().take(64).map(|b| b.to_ascii_lowercase() as char).collect();
        return head.contains("<svg") || head.contains("<?xml");
    }
    true
}

/// Bounded backoff between download attempts on a worker: 150 ms doubling per attempt,
/// capped at 600 ms. Attempt counts are themselves bounded by the caller (one extra
/// attempt for foreground work, none for speculative).
fn retry_delay(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_millis(150u64 << attempt.min(2))
}

// ---------------------------------------------------------------------------------------------------------------
// Astra P0 experiment switches (read once; on Android forwarded from `debug.jasktv.*` by
// `android::forward_diag_env`). Unset/invalid keeps the stock defaults everywhere below.

/// Parses `JASKTV_ART_WORKERS`: 2, 4 or 8 image-pool workers; anything else keeps 8.
#[cfg(not(target_arch = "wasm32"))]
fn parse_art_workers(raw: Option<&str>) -> usize {
    match raw.map(str::trim) {
        Some("2") => 2,
        Some("4") => 4,
        _ => 8,
    }
}

/// Image-pool worker count (`JASKTV_ART_WORKERS`), read once at first pool start.
#[cfg(not(target_arch = "wasm32"))]
fn art_workers() -> usize {
    static WORKERS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *WORKERS.get_or_init(|| parse_art_workers(std::env::var("JASKTV_ART_WORKERS").ok().as_deref()))
}

/// Parses `JASKTV_ART_AHEAD`: 0, 1 or 2 speculative downloads in flight; anything else
/// keeps `default` (2 on Android, 4 elsewhere, as before).
#[cfg(not(target_arch = "wasm32"))]
fn parse_art_ahead(raw: Option<&str>, default: usize) -> usize {
    match raw.map(str::trim) {
        Some("0") => 0,
        Some("1") => 1,
        Some("2") => 2,
        _ => default,
    }
}

/// Parses `JASKTV_APPLY_PER_FRAME`: `2`/`4` cap each arrival batch at that many applies,
/// `unlimited` (and `0`) lift the count cap entirely; anything else is no override.
#[cfg(not(target_arch = "wasm32"))]
fn parse_apply_per_frame(raw: Option<&str>) -> Option<usize> {
    match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("2") => Some(2),
        Some("4") => Some(4),
        Some("unlimited") | Some("0") => Some(usize::MAX),
        _ => None,
    }
}

/// The `JASKTV_APPLY_PER_FRAME` override, read once. When set it replaces both arrival
/// quotas in `batcher_loop` (the pacing agent's `JASKTV_ART_APPLY_PER_FRAME` foreground
/// quota still applies when this is unset); `unlimited` also lifts the per-batch time
/// budget there, so a batch drains the whole queue in one UI update.
#[cfg(not(target_arch = "wasm32"))]
fn apply_per_frame_quota() -> Option<usize> {
    static QUOTA: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *QUOTA.get_or_init(|| parse_apply_per_frame(std::env::var("JASKTV_APPLY_PER_FRAME").ok().as_deref()))
}

/// Rate-limited download-failure log (first failure, then every 64th) so a dead server
/// cannot flood the log from eight workers. The target URL is scrubbed first: it can
/// carry the manual-server secret prefix and must never reach the log.
#[cfg(not(target_arch = "wasm32"))]
static IMAGE_FAILURES: AtomicUsize = AtomicUsize::new(0);

#[cfg(not(target_arch = "wasm32"))]
fn log_image_failure(target: &str, reason: &str) {
    let n = IMAGE_FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 || n % 64 == 0 {
        let reason: String = reason.replace(target, "<img>").chars().take(80).collect();
        eprintln!("jasktv: image download failed ({n} so far): {reason}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod pool {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Arc, Mutex, OnceLock};
    use super::{ImagePriority, RequestState};
    type Job = Box<dyn FnOnce() + Send>;
    static JOBS: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    // Queued artwork, oldest enqueue sequence first. Workers pick by priority class
    // (`Focused` > `Visible` > `Nearby` > `Speculative`), then oldest sequence within a
    // class (`select_next_index`): visible work is never starved by newer visible work,
    // and speculative work only runs in the ahead slots below. Each queued job carries
    // the route generation it was enqueued in and shares a `RequestState` with any
    // promotion of it: a route change bumps the generation and clears the queue, so
    // obsolete artwork is dropped before it reaches the network, and a worker or a
    // completion that meets a stale generation drops the work instead of running it.
    type ImageWork = Box<dyn FnOnce(Arc<RequestState>) + Send>;
    struct ImageJob { url: String, priority: ImagePriority, generation: u64, seq: u64, state: Arc<RequestState>, work: ImageWork, at: Option<std::time::Instant> }
    type Images = std::collections::VecDeque<ImageJob>;
    static IMAGES: Mutex<Images> = Mutex::new(Images::new());
    static READY: std::sync::Condvar = std::sync::Condvar::new();
    static IMAGE_GENERATION: AtomicU64 = AtomicU64::new(1);
    static IMAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    // The queued-or-downloading request per URL, so `promote` can upgrade a download
    // that is already running (its shared `RequestState` priority is read again at
    // completion) and so a re-request can upgrade the in-flight attempt. An entry is
    // removed when its job finishes or is dropped; lock order is always IMAGES, then
    // this map, never the reverse.
    static REGISTRY: std::sync::LazyLock<Mutex<HashMap<String, Arc<RequestState>>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

    /// The pool's current route generation. A request enqueued under an older generation
    /// is obsolete: workers drop it queued or running, completions drop it undelivered.
    pub(super) fn generation() -> u64 { IMAGE_GENERATION.load(std::sync::atomic::Ordering::SeqCst) }

    /// Which queued entry a worker runs next, over `(priority, seq, generation)` triples:
    /// current-generation entries only; foreground classes (Visible and up) always run,
    /// speculative classes only while an ahead slot is free (`ahead_running < max_ahead`);
    /// highest class first, then oldest sequence within the class. Pure, for testing.
    pub(super) fn select_next_index(entries: &[(ImagePriority, u64, u64)], generation: u64, ahead_running: usize, max_ahead: usize) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (i, (prio, seq, entry_gen)) in entries.iter().enumerate() {
            if *entry_gen != generation { continue; }
            if !prio.foreground() && ahead_running >= max_ahead { continue; }
            match best {
                None => best = Some(i),
                Some(b) => {
                    let (bp, bs, _) = entries[b];
                    if *prio > bp || (*prio == bp && *seq < bs) { best = Some(i); }
                }
            }
        }
        best
    }

    /// Removes `state` from the registry when it is still the registered request for
    /// `url` (a newer request for the same URL may already have replaced it).
    fn untrack(url: &str, state: &Arc<RequestState>) {
        let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        if reg.get(url).is_some_and(|s| Arc::ptr_eq(s, state)) { reg.remove(url); }
    }

    /// Drops every queued entry from an older route generation (their closures never
    /// run, so obsolete artwork never reaches the network). Caller holds the queue lock.
    fn drop_stale_locked(q: &mut Images, generation: u64) {
        let mut i = 0;
        while i < q.len() {
            if q[i].generation != generation {
                let entry = q.remove(i).unwrap();
                untrack(&entry.url, &entry.state);
            } else { i += 1; }
        }
    }

    /// Speculative (`ahead`) downloads in flight at once. Foreground jobs never count
    /// against this, so the workers beyond these always take visible art immediately,
    /// however long the lookahead queue behind them is. Android/Fire TV gets the tighter
    /// cap: the client lookaheads one shelf, and on a weak CPU two speculative downloads
    /// are enough to stay ahead of a scroll without starving the cards on screen.
    /// `JASKTV_ART_AHEAD` (0|1|2) overrides the cap for A/B runs; unset keeps these.
    #[cfg(target_os = "android")]
    const DEFAULT_MAX_AHEAD_RUNNING: usize = 2;
    #[cfg(not(target_os = "android"))]
    const DEFAULT_MAX_AHEAD_RUNNING: usize = 4;

    fn max_ahead_running() -> usize {
        static MAX_AHEAD: OnceLock<usize> = OnceLock::new();
        *MAX_AHEAD.get_or_init(|| {
            super::parse_art_ahead(
                std::env::var("JASKTV_ART_AHEAD").ok().as_deref(),
                DEFAULT_MAX_AHEAD_RUNNING,
            )
        })
    }

    static AHEAD_RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Releases one ahead slot when its job leaves the worker, however it leaves,
    /// and wakes any workers waiting because the ahead limit was reached. The release
    /// is claimed through the request's `slot_held` flag, so a promotion that already
    /// released the slot of a now-foreground download cannot double-release it here.
    struct AheadGuard { state: Arc<RequestState> }

    impl Drop for AheadGuard {
        fn drop(&mut self) {
            // Decrement and wake under the queue lock: workers scan under the same
            // lock before waiting, so the wakeup cannot slip between scan and wait.
            let _queue = IMAGES.lock().unwrap_or_else(|e| e.into_inner());
            if self.state.slot_held.swap(false, std::sync::atomic::Ordering::SeqCst) {
                AHEAD_RUNNING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
            READY.notify_all();
        }
    }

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

    /// General API work queued but not yet picked up by a worker. The queue is unbounded (dropping
    /// a load could wedge a page), so depth is instrumented instead: it only grows while core is
    /// unreachable or slower than the UI asks, which is exactly when the log line matters.
    static API_DEPTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    pub fn api(job: Job) {
        use std::sync::atomic::Ordering::Relaxed;
        let depth = API_DEPTH.fetch_add(1, Relaxed) + 1;
        if depth == 64 || depth % 256 == 0 { eprintln!("jasktv: api queue depth {depth}"); }
        let job: Job = Box::new(move || { API_DEPTH.fetch_sub(1, Relaxed); job(); });
        if JOBS.get_or_init(|| start(4)).lock().unwrap().send(job).is_err() { API_DEPTH.fetch_sub(1, Relaxed); }
    }

    /// A thread that does only the newest of what it's given: what was asked for the letters before is of no use any more.
    struct Newest { job: Mutex<Option<Job>>, ready: std::sync::Condvar, start: std::sync::Once }

    impl Newest {
        const fn new() -> Newest { Newest { job: Mutex::new(None), ready: std::sync::Condvar::new(), start: std::sync::Once::new() } }
        fn put(&'static self, job: Job) {
            self.start.call_once(|| {
                std::thread::spawn(|| loop {
                    let job = {
                        let mut pending = self.job.lock().unwrap();
                        while pending.is_none() { pending = self.ready.wait(pending).unwrap(); }
                        pending.take().unwrap()
                    };
                    job();
                });
            });
            *self.job.lock().unwrap() = Some(job);
            self.ready.notify_one();
        }
        fn cancel(&self) { self.job.lock().unwrap().take(); }
    }

    /// Films and shows, which take a few milliseconds, apart from the rest of a search, which can take much longer.
    static TITLES: Newest = Newest::new();
    static SEARCH: Newest = Newest::new();

    pub fn get(path: &str, job: Job) {
        if path.starts_with("/api/search/all?") {
            SEARCH.put(job);
        } else if path.starts_with("/api/search/titles?") {
            TITLES.put(job);
        } else if path.starts_with("/api/scores/movie/") || path.starts_with("/api/scores/show/") || path.starts_with("/api/card-art/") || path == "/api/free/now" {
            // Visible card ratings must not queue ahead of navigation and playback requests.
            static RATINGS: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
            let _ = RATINGS.get_or_init(|| start(2)).lock().unwrap().send(job);
        } else if path.starts_with("/api/probe?") && !path.ends_with("&play=1") {
            // Core reads a playlist's files one after another, so a sheet's dozen can take half a minute: pages and
            // playback mustn't wait behind them. The player's own (play=1) goes with the rest.
            static PROBES: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
            let _ = PROBES.get_or_init(|| start(2)).lock().unwrap().send(job);
        } else if path.starts_with("/api/title/") && path.ends_with(super::AT_HAND) {
            // Answered in a few milliseconds, so never behind pages that wait for the internet.
            static AT_HAND: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
            let _ = AT_HAND.get_or_init(|| start(1)).lock().unwrap().send(job);
        } else if path == "/health" || path == "/api/devices" || path.starts_with("/api/skips?") {
            static CONTROL: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
            let _ = CONTROL.get_or_init(|| start(2)).lock().unwrap().send(job);
        } else {
            api(job);
        }
    }

    pub fn cancel_search() { TITLES.cancel(); SEARCH.cancel(); }


    pub fn analysis(job: Job) {
        static ANALYSIS: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
        let _ = ANALYSIS.get_or_init(|| start(1)).lock().unwrap().send(job);
    }

    pub fn image(url: String, priority: ImagePriority, work: ImageWork) -> bool {
        static START: std::sync::Once = std::sync::Once::new();
        START.call_once(|| {
            for _ in 0..super::art_workers() {
                std::thread::spawn(|| loop {
                    let (url, work, state, ahead_slot, enqueued_at) = {
                        let mut q = IMAGES.lock().unwrap();
                        'wait: loop {
                            let generation = IMAGE_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
                            drop_stale_locked(&mut q, generation);
                            // The next job by priority class, then oldest sequence
                            // (`select_next_index`): speculative-class work only takes an
                            // ahead slot, and the slot is taken under the queue lock, so
                            // two workers cannot both take the last one.
                            let metas: Vec<(ImagePriority, u64, u64)> = q.iter().map(|e| (e.priority, e.seq, e.generation)).collect();
                            let ahead_running = AHEAD_RUNNING.load(std::sync::atomic::Ordering::SeqCst);
                            if let Some(i) = select_next_index(&metas, generation, ahead_running, max_ahead_running()) {
                                let entry = q.remove(i).unwrap();
                                let ahead_slot = !entry.priority.foreground();
                                if ahead_slot {
                                    AHEAD_RUNNING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                    entry.state.slot_held.store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                                break 'wait (entry.url, entry.work, entry.state, ahead_slot, entry.at);
                            }
                            // Nothing runnable: the queue is empty, or every queued job is
                            // ahead work while the ahead limit is reached. Wakeups come from
                            // enqueues/promotion and from AheadGuard (a slot freeing).
                            q = READY.wait(q).unwrap();
                        }
                    };
                    if let Some(at) = enqueued_at {
                        crate::trace::note_pool_wait(std::time::Instant::now().saturating_duration_since(at));
                    }
                    let _ahead_slot = if ahead_slot { Some(AheadGuard { state: state.clone() }) } else { None };
                    // A panicking job must not shrink the pool (the guard still frees its
                    // ahead slot outside the catch, before this worker picks again).
                    let run_state = state.clone();
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || work(run_state)));
                    untrack(&url, &state);
                });
            }
        });
        let mut q = IMAGES.lock().unwrap();
        // One queued job per URL: a re-request replaces the older queued closure (which may
        // carry a stale slot token after a retry), so the newest attempt is the one that runs.
        // The replacement keeps the stronger of the two priorities and reuses the older
        // request's shared state (upgraded in place): a speculative re-request must never
        // downgrade a queued foreground job (e.g. an expired foreground slot being retried
        // while lookahead asks for the same URL), and a foreground re-request upgrades a
        // queued speculative job. A stale-generation entry is already dead, so it does not
        // lend its priority to the new request. A request for a URL that is already
        // downloading keeps its own (newer) state and closure — two attempts may race, and
        // the caller's slot token discards the loser — but the in-flight attempt's shared
        // priority is upgraded too, so its completion is batched at the stronger class.
        // No ahead slot is taken at enqueue time (workers take one only when they pop the
        // job), so replacing or dropping a queued entry cannot leak `AHEAD_RUNNING`.
        // Generation is read under the queue lock, after any route-change bump/clear.
        let generation = IMAGE_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
        drop_stale_locked(&mut q, generation);
        let mut effective = priority;
        let state = if let Some(i) = q.iter().position(|entry| entry.url == url) {
            let old = q.remove(i).unwrap();
            effective = effective.max(old.priority);
            old.state.upgrade(effective);
            old.state.clone()
        } else {
            let state = Arc::new(RequestState::new(priority, generation));
            if let Some(running) = REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).get(&url).cloned() {
                running.upgrade(priority);
            }
            state
        };
        // Caps. Speculative lookahead is bounded separately, and only the strongest
        // priority of a replacement counts. Past the total cap the queue is not draining
        // (core unreachable): a stronger request still gets in by dropping the weakest,
        // oldest queued job, so visible work is never turned away behind speculative
        // backlog; a request that cannot displace anything is refused (the caller keeps
        // a retry, as before).
        const MAX_QUEUED: usize = 512;
        const MAX_AHEAD_QUEUED: usize = 128;
        if !effective.foreground() && q.iter().filter(|e| !e.priority.foreground()).count() >= MAX_AHEAD_QUEUED { untrack(&url, &state); return false; }
        if q.len() >= MAX_QUEUED {
            let victim = q.iter().enumerate()
                .filter(|(_, e)| e.priority < effective)
                .min_by(|(_, a), (_, b)| a.priority.cmp(&b.priority).then(a.seq.cmp(&b.seq)))
                .map(|(i, _)| i);
            match victim {
                Some(i) => { let entry = q.remove(i).unwrap(); untrack(&entry.url, &entry.state); }
                None => {
                    static DROPPED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                    let n = DROPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    if n % 256 == 0 { eprintln!("jasktv: image queue full, dropped {n} requests so far"); }
                    untrack(&url, &state);
                    return false;
                }
            }
        }
        let seq = IMAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let at = crate::trace::enabled().then(std::time::Instant::now);
        q.push_back(ImageJob { url: url.clone(), priority: effective, generation, seq, state: state.clone(), work, at });
        REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).insert(url, state);
        READY.notify_all();
        true
    }

    /// Raises queued *and already-downloading* work for `url` to at least `priority`:
    /// the queued entry's class, the shared state every attempt of the request reads at
    /// completion, and any ahead slot a promoted download no longer needs (released
    /// here, claimed through `slot_held` so the worker's guard cannot release it twice).
    /// A pending speculative *arrival* for the URL is reclassified into the foreground
    /// batch queue as well (`super::promote_arrival`), so art that finished downloading
    /// as speculation but became visible before its batch applied is not held back.
    /// Never lowers a priority, and a stale-generation request is left alone.
    pub fn promote_priority(url: &str, priority: ImagePriority) {
        {
            let mut q = IMAGES.lock().unwrap();
            let generation = IMAGE_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
            drop_stale_locked(&mut q, generation);
            for entry in q.iter_mut().filter(|e| e.url == url) {
                if priority > entry.priority { entry.priority = priority; }
                entry.state.upgrade(entry.priority);
            }
            let running = REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).get(url).cloned();
            if let Some(state) = running {
                if state.generation() == generation {
                    state.upgrade(priority);
                    if priority.foreground() && state.slot_held.swap(false, std::sync::atomic::Ordering::SeqCst) {
                        AHEAD_RUNNING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }
            READY.notify_all();
        }
        super::promote_arrival(url, priority);
    }

    pub fn promote(url: &str) { promote_priority(url, ImagePriority::Visible); }

    /// Drops every queued (not yet downloading) image job and starts a fresh route
    /// generation, so pages left behind stop occupying worker capacity. Jobs already
    /// downloading run to completion; their slot-token guard discards the result.
    /// The generation is bumped while holding the queue lock, so a job enqueued
    /// concurrently either lands in the old generation (and is cleared here) or in the
    /// new one (and survives) — never neither.
    pub fn cancel_route_images() {
        let mut q = IMAGES.lock().unwrap();
        IMAGE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        q.clear();
        REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).clear();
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

/// Incremental matching uses a separate worker from uploads, which can block on the server.
#[cfg(engine)]
pub fn analysis(work: impl FnOnce() + Send + 'static) {
    pool::analysis(Box::new(work));
}

/// Runs `work` on the tap queue (see `pool::background`): bounded, FIFO, one worker. In the
/// browser there is no tap (engine builds only), so jobs are dropped.
#[cfg(not(target_arch = "wasm32"))]
pub fn background(group: String, len: usize, final_: bool, work: impl FnOnce() + Send + 'static) -> bool {
    pool::background(group, len, final_, Box::new(work))
}

#[cfg(target_arch = "wasm32")]
pub fn background(_group: String, _len: usize, _final_: bool, _work: impl FnOnce() + Send + 'static) -> bool { false }

pub fn cancel_search() {
    #[cfg(not(target_arch = "wasm32"))]
    pool::cancel_search();
}

/// Drops queued artwork from the route being left (see `pool::cancel_route_images`), so the
/// image workers only download for the page now showing. In the browser there is no queue:
/// in-flight fetches finish and their slot-token guard discards the result.
pub fn cancel_route_images() {
    #[cfg(not(target_arch = "wasm32"))]
    {
        pool::cancel_route_images();
        // Downloaded-but-unapplied arrivals for the route being left are dropped too:
        // the batchers would discard them as stale at drain time; clearing here frees
        // their bytes immediately instead of holding them until the next batch.
        ARRIVED_FG.lock().unwrap_or_else(|e| e.into_inner()).q.clear();
        ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner()).q.clear();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn answer<T>(target: &str, r: Result<T, ureq::Error>) -> Result<T, String> {
    match &r {
        Ok(_) => note_answer(target, None),
        Err(ureq::Error::StatusCode(code)) => note_answer(target, Some(*code)),
        Err(_) => {}
    }
    r.map_err(|e| e.to_string())
}

/// Ends the address of a title's page asked for as core knows it, without waiting for anyone.
pub const AT_HAND: &str = "&now=1";

#[cfg(test)]
thread_local! {
    static TEST_GET: std::cell::RefCell<Option<(String, Result<String, String>)>> = const { std::cell::RefCell::new(None) };
}

/// Stands in for one GET /api answer on this test thread; `body` is parsed as the route's own type.
#[cfg(test)]
pub(crate) fn test_get(path: &str, body: Result<String, String>) {
    TEST_GET.with(|g| *g.borrow_mut() = Some((path.to_string(), body)));
}

/// GETs `path` from the server and hands the parsed answer to `apply` on the UI thread.
pub fn get<T: DeserializeOwned + Send + 'static>(handle: &AppHandle<State>, path: &str,
    apply: impl FnOnce(&mut State, Result<T, String>, &mut Tx) + Send + 'static) {
    #[cfg(test)]
    if path.starts_with("/api/skips?") { SKIPS_PATHS.with(|p| p.borrow_mut().push(path.to_string())); }
    let target = url(path);
    let handle = handle.clone();
    note_api_request();
    #[cfg(test)]
    let fake = TEST_GET.with(|g| {
        let mut g = g.borrow_mut();
        if g.as_ref().is_some_and(|(p, _)| p == path) { g.take().map(|(_, r)| r) } else { None }
    });
    #[cfg(test)]
    if let Some(reply) = fake {
        let result = reply.and_then(|s| serde_json::from_str::<T>(&s).map_err(|e| e.to_string()));
        handle.update(move |s, tx| { s.enter(); apply(s, result, tx); });
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    pool::get(path, Box::new(move || {
        let body = answer(&target, pool::agent().get(&target).call())
            .and_then(|mut r| r.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| e.to_string()));
        if let Ok(bytes) = &body { crate::startup::mark("app.core.ready"); note_api_response(bytes.len()); }
        let result = body.and_then(|b| serde_json::from_slice::<T>(&b).map_err(|e| e.to_string()));
        handle.update(move |s, tx| { s.enter(); apply(s, result, tx) });
    }));
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    let near = crate::demo::answer(path, "");
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        #[cfg(feature = "demo")]
        if let Some(v) = near { let result = serde_json::from_value::<T>(v).map_err(|e| e.to_string()); handle.update(move |s, tx| { s.enter(); apply(s, result, tx) }); return; }
        let result = web::fetch_bytes(&target, None).await.and_then(|b| { note_api_response(b.len()); serde_json::from_slice::<T>(&b).map_err(|e| e.to_string()) });
        handle.update(move |s, tx| { s.enter(); apply(s, result, tx) });
    });
}

/// POSTs raw (already-encoded) bytes to `path`; the answer is ignored.
#[cfg(not(target_arch = "wasm32"))]
pub fn post_bytes(path: &str, body: Vec<u8>) {
    note_api_request();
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
    note_api_request();
    let target = url(path);
    #[cfg(not(target_arch = "wasm32"))]
    pool::post(path, Box::new(move || { let _ = pool::agent().post(&target).header("Content-Type", "text/plain").send(body.as_bytes()); }));
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move { let _ = web::fetch_bytes(&target, Some(body)).await; });
}

#[cfg(test)]
thread_local! {
    static TEST_PHONE_POSTS: std::cell::RefCell<Vec<(String, Box<dyn FnOnce(&mut State, Result<serde_json::Value, String>, &mut Tx) -> bool>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Keeps each phone-form POST on this test thread aside so a test can answer them, in any order.
#[cfg(test)]
pub(crate) fn take_test_phone_posts() -> Vec<(String, Box<dyn FnOnce(&mut State, Result<serde_json::Value, String>, &mut Tx) -> bool>)> {
    TEST_PHONE_POSTS.with(|p| std::mem::take(&mut *p.borrow_mut()))
}

/// POSTs a JSON body to `path` and hands the JSON answer to `apply` (Err when it fails or answers an error).
pub fn post_then(handle: &AppHandle<State>, path: &str, body: String,
    apply: impl FnOnce(&mut State, Result<serde_json::Value, String>, &mut Tx) + Send + 'static) {
    post_then_if(handle, path, body, move |s, r, tx| { apply(s, r, tx); true });
}

/// The same as [post_then], when `apply` says whether the view sees a change: a poll that brought nothing new redraws nothing.
pub fn post_then_if(handle: &AppHandle<State>, path: &str, body: String,
    apply: impl FnOnce(&mut State, Result<serde_json::Value, String>, &mut Tx) -> bool + Send + 'static) {
    #[cfg(test)]
    if path.starts_with("/api/phone-form/") {
        TEST_PHONE_POSTS.with(|p| p.borrow_mut().push((path.to_string(), Box::new(move |s: &mut State, r: Result<serde_json::Value, String>, tx: &mut Tx| { s.enter(); apply(s, r, tx) }))));
        return;
    }
    let handle = handle.clone();
    post_net(path, body, move |result| handle.update_if(move |s, tx| { s.enter(); apply(s, result, tx) }));
}

/// POSTs a JSON body to `path` and hands the JSON answer to `done` where the request ran (a network worker; in the
/// browser, the main thread), the moment it is in. Nothing waits for the UI, so work chained on it goes on after a
/// closed window.
pub fn post_net(path: &str, body: String, done: impl FnOnce(Result<serde_json::Value, String>) + Send + 'static) {
    let target = url(path);
    note_api_request();
    #[cfg(not(target_arch = "wasm32"))]
    pool::post(path, Box::new(move || {
        let body = answer(&target, pool::agent().post(&target).header("Content-Type", "text/plain").send(body.as_bytes()))
            .and_then(|mut r| r.body_mut().read_to_vec().map_err(|e| e.to_string()));
        if let Ok(bytes) = &body { note_api_response(bytes.len()); }
        done(body.and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())));
    }));
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    let near = crate::demo::answer(path, &body);
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        #[cfg(feature = "demo")]
        if let Some(v) = near { done(Ok(v)); return; }
        done(web::fetch_bytes(&target, Some(body)).await.and_then(|b| { note_api_response(b.len()); serde_json::from_slice(&b).map_err(|e| e.to_string()) }));
    });
}

/// Opens the server's dashboard in the browser, through a link that works once: the token or secret in [`base`] would
/// stay in the browser's history.
pub fn open_dashboard(handle: &AppHandle<State>) {
    post_then(handle, "/admin/open-link", String::new(), |_, r, tx| {
        let path = r.ok().and_then(|v| v["path"].as_str().map(str::to_string)).unwrap_or_else(|| "/".into());
        let _ = tx.open_url(&format!("{}{path}", shown_base()));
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
            handle.update(move |s, _| { s.enter(); apply(s, bytes) });
        });
    }
}

/// GETs `target` and computes `f` on the fetching worker, delivering `f`'s answer on the UI thread
/// (for work driven by fetched bytes that is too heavy for the UI thread, like image decoding).
/// In the browser there is no worker: `f` runs after the fetch, on the main thread.
pub fn mapped<T: Send + 'static>(handle: &AppHandle<State>, target: String,
    f: impl FnOnce(Option<Vec<u8>>) -> T + Send + 'static,
    apply: impl FnOnce(&mut State, T) + Send + 'static) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let handle = handle.clone();
        pool::api(Box::new(move || {
            let bytes = pool::agent().get(&target).call().ok()
                .and_then(|mut r| r.body_mut().with_config().limit(16 << 20).read_to_vec().ok());
            let out = f(bytes);
            handle.update(move |s, _| { s.enter(); apply(s, out) });
        }));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let handle = handle.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let bytes = web::fetch_bytes(&target, None).await.ok();
            let out = f(bytes);
            handle.update(move |s, _| { s.enter(); apply(s, out) });
        });
    }
}

/// Downloads `target` on an image worker with a bounded retry (one extra attempt for
/// foreground classes, none for speculative), dropping the work before any network
/// attempt if its route generation went stale. Bodies that are plainly not an image
/// (empty, or a JSON/HTML error page) fail here instead of poisoning a cache slot.
/// Failures are logged rate-limited. Returns the compressed bytes.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_image_bytes(state: &RequestState, target: &str, priority: ImagePriority) -> Option<Vec<u8>> {
    fetch_image_bytes_with(state, target, priority, |target, priority| {
        #[cfg(engine)]
        { embedded_image(target, priority) }
        #[cfg(not(engine))]
        { let _ = (target, priority); None }
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_image_bytes_with(
    state: &RequestState,
    target: &str,
    priority: ImagePriority,
    cached: impl Fn(&str, ImagePriority) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    let attempts = if priority.foreground() { 2 } else { 1 };
    for attempt in 0..attempts {
        if state.generation() != pool::generation() { return None; }
        if let Some(bytes) = cached(target, priority).filter(|b| plausible_image(b)) { return Some(bytes); }
        match pool::agent().get(target.split('#').next().unwrap_or(target)).call().map_err(|e| e.to_string())
            .and_then(|mut r| r.body_mut().with_config().limit(16 << 20).read_to_vec().map_err(|e| e.to_string())) {
            Ok(bytes) if plausible_image(&bytes) => return Some(bytes),
            Ok(_) => log_image_failure(target, "response was not an image"),
            Err(e) => log_image_failure(target, &e),
        }
        if attempt + 1 < attempts { std::thread::sleep(retry_delay(attempt)); }
    }
    None
}

/// Shared core of `image_bytes`/`image_prepared`: the download runs on the image pool,
/// `prepare` (identity for raw bytes; hash + shared conversion for `PreparedImage`)
/// runs on that worker, and only the finished payload is delivered. Completion reads
/// the request's *current* priority and route generation from its shared state — a
/// speculative download promoted while queued or running is batched as foreground, and
/// a completion from a route already left is dropped here, before it can schedule a
/// UI update at all.
#[cfg(not(target_arch = "wasm32"))]
fn image_core<T: Send + 'static>(handle: &AppHandle<State>, target: String, priority: ImagePriority,
    prepare: impl FnOnce(Vec<u8>) -> T + Send + 'static,
    apply: impl FnOnce(&mut State, Option<T>) + Send + 'static) -> bool {
    note_image_request();
    crate::trace::note_image_request();
    let handle = handle.clone();
    pool::image(target.clone(), priority, Box::new(move |state| {
        let bytes = fetch_image_bytes(&state, &target, priority);
        if state.generation() != pool::generation() { return; }
        if let Some(bytes) = &bytes { crate::startup::mark("app.art.first"); note_image_loaded(bytes.len()); }
        let payload = bytes.map(prepare);
        let current = state.priority();
        arrived(&handle, target, Box::new(move |s: &mut State| apply(s, payload)), current, state.generation());
    }))
}

/// Image bytes (natively; the browser loads images itself through `ImageCache::url`).
/// Kept for existing callers: the scheduling, promotion, and bounded-batching fixes
/// above all apply, but the payload is raw bytes, so the caller still pays the cache
/// hash on the UI thread. Prefer `image_prepared`, which moves that hash (and the
/// shared conversion) to the download worker.
#[cfg(not(target_arch = "wasm32"))]
pub fn image_bytes(handle: &AppHandle<State>, target: String, ahead: bool, apply: impl FnOnce(&mut State, Option<Vec<u8>>) + Send + 'static) -> bool {
    image_core(handle, target, ImagePriority::from_ahead(ahead), |b| b, apply)
}

#[cfg(target_arch = "wasm32")]
pub fn image_bytes(handle: &AppHandle<State>, target: String, _ahead: bool, apply: impl FnOnce(&mut State, Option<Vec<u8>>) + Send + 'static) -> bool {
    let handle = handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let bytes = web::fetch_bytes(&target, None).await.ok().filter(|b| plausible_image(b));
        handle.update(move |s, _| { s.enter(); apply(s, bytes) });
    });
    true
}

/// The network logos that have come with nothing see-through in them: in white they would be plain boxes.
static SOLID_LOGOS: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Looks at a network's logo as it comes, on the thread that fetched it: its pixels can't be read once it is drawn.
pub(crate) fn note_solid_logo(url: &str, bytes: &[u8]) {
    let solid = bytes.starts_with(&[0xFF, 0xD8]) || ::image::load_from_memory(bytes).is_ok_and(|img| !img.color().has_alpha() || {
        let px = img.to_rgba8();
        px.pixels().filter(|p| p.0[3] >= 128).count() * 20 >= px.pixels().len() * 19
    });
    if solid { SOLID_LOGOS.lock().unwrap().insert(url.to_string()); }
}

/// Whether the network logo asked for as `url` fills its whole box, and so can't be drawn in white.
pub(crate) fn solid_logo(url: &str) -> bool { SOLID_LOGOS.lock().unwrap().contains(url) }

/// Image bytes prepared on the download worker for a cheap UI apply: the compressed
/// bytes are hashed and converted to shared `Arc<[u8]>` there, and `apply` receives a
/// [`PreparedImage`] to register with `ImageCache::load_keyed` (see
/// [`PreparedImage::load`]) instead of re-hashing the full image on the update path.
/// `priority` is the scheduling class described on [`ImagePriority`]; promotions after
/// enqueue (queued, running, or awaiting application) are honoured at completion.
/// In the browser there is no worker pool: the fetch completes on the main thread and
/// the same preparation runs there, as it must.
pub fn image_prepared(handle: &AppHandle<State>, target: String, priority: ImagePriority,
    apply: impl FnOnce(&mut State, Option<PreparedImage>) + Send + 'static) -> bool {
    let name = target.clone();
    let prepare = move |b: Vec<u8>| {
        let edge = edge_of(&name);
        // Small enough to be a logo, which may be too dark for the page.
        if let Some(edge) = edge.filter(|e| *e <= crate::ui::live::LOGO_EDGE) { crate::ui::live::read_logo(&name, edge, &b); }
        if name.contains("/w154/") { note_solid_logo(&name, &b); }
        PreparedImage { key: image_key(&b), bytes: std::sync::Arc::from(b), edge }
    };
    #[cfg(not(target_arch = "wasm32"))]
    { image_core(handle, target, priority, prepare, apply) }
    #[cfg(target_arch = "wasm32")]
    {
        note_image_request();
        let handle = handle.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let prepared = web::fetch_bytes(&target, None).await.ok().filter(|b| plausible_image(b))
                .map(prepare);
            if let Some(p) = &prepared { note_image_loaded(p.bytes.len()); }
            handle.update(move |s, _| { s.enter(); apply(s, prepared) });
        });
        true
    }
}

/// Completed images waiting to be applied together, in two queues that never drain into
/// each other. Each image waking the window on its own drew an extra frame out of step
/// with the display (about 20 a second while flinging past new rows), and each of those
/// made the next refresh miss; applied in batches, a fling stays on the display's
/// clock. Two things changed from the old single-window design: a batcher thread (not a
/// download worker) paces the flushes, and each flush is *bounded* — at most a few
/// foreground (or fewer speculative) applies, and at most ~1–2 ms of apply work, per UI
/// update — so a slow frame cannot accumulate an unbounded drain behind it, speculative
/// completions cannot hold back foreground ones. A flush does not rebuild the page itself:
/// `Images::redraw_soon` shows several flushes with one rebuild. Backlog past a budget
/// stays queued for the next batch window. Arrivals carry their route generation and are
/// dropped at drain time if the route has moved on.
#[cfg(not(target_arch = "wasm32"))]
struct Arrival {
    url: String,
    priority: ImagePriority,
    generation: u64,
    seq: u64,
    apply: Box<dyn FnOnce(&mut State) + Send>,
    // Enqueue time, only stamped when the sequence trace is on (batch-wait latency).
    at: Option<std::time::Instant>,
}

#[cfg(not(target_arch = "wasm32"))]
struct ArrivalQueue {
    q: std::collections::VecDeque<Arrival>,
    handle: Option<AppHandle<State>>,
    // True while one batcher-posted `AppHandle::update` for this queue is pending
    // (claimed under this mutex by `batcher_loop`, cleared by `ScheduledGuard` when
    // that callback runs, panics, or is dropped unrun). While it is set the batcher
    // posts nothing more, so at most one callback per queue can pile up in Rune's
    // update queue however long the UI thread stalls; further completions wait in
    // `q` here instead.
    scheduled: bool,
}

#[cfg(not(target_arch = "wasm32"))]
static ARRIVED_FG: std::sync::Mutex<ArrivalQueue> = std::sync::Mutex::new(ArrivalQueue { q: std::collections::VecDeque::new(), handle: None, scheduled: false });
#[cfg(not(target_arch = "wasm32"))]
static ARRIVED_SPEC: std::sync::Mutex<ArrivalQueue> = std::sync::Mutex::new(ArrivalQueue { q: std::collections::VecDeque::new(), handle: None, scheduled: false });
#[cfg(not(target_arch = "wasm32"))]
static ARRIVED_FG_READY: std::sync::Condvar = std::sync::Condvar::new();
#[cfg(not(target_arch = "wasm32"))]
static ARRIVED_SPEC_READY: std::sync::Condvar = std::sync::Condvar::new();
#[cfg(not(target_arch = "wasm32"))]
static ARRIVED_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
#[cfg(not(target_arch = "wasm32"))]
const ARRIVED_FOREGROUND_BATCH: std::time::Duration = std::time::Duration::from_millis(8);
#[cfg(not(target_arch = "wasm32"))]
const ARRIVED_AHEAD_BATCH: std::time::Duration = std::time::Duration::from_millis(50);
/// Foreground arrivals applied per batcher batch. `JASKTV_ART_APPLY_PER_FRAME`
/// overrides it (on Android also `debug.jasktv.artapply`, forwarded by
/// `android::forward_diag_env`): unset or invalid keeps the default 4, `0` means
/// unlimited (the whole queue per batch). Read once, like other env knobs.
#[cfg(not(target_arch = "wasm32"))]
fn arrived_foreground_quota() -> usize {
    static QUOTA: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *QUOTA.get_or_init(|| art_apply_quota_value(std::env::var("JASKTV_ART_APPLY_PER_FRAME").ok().as_deref()))
}

/// Parses a `JASKTV_ART_APPLY_PER_FRAME` value: a positive count caps the batch,
/// `0` is unlimited, anything else (unset/invalid) keeps the default of 4.
#[cfg(not(target_arch = "wasm32"))]
fn art_apply_quota_value(raw: Option<&str>) -> usize {
    match raw.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(0) => usize::MAX,
        Some(n) => n,
        None => 4,
    }
}
#[cfg(not(target_arch = "wasm32"))]
const ARRIVED_SPEC_QUOTA: usize = 2;
#[cfg(not(target_arch = "wasm32"))]
const ARRIVED_FOREGROUND_BUDGET: std::time::Duration = std::time::Duration::from_millis(2);
#[cfg(not(target_arch = "wasm32"))]
const ARRIVED_SPEC_BUDGET: std::time::Duration = std::time::Duration::from_millis(1);

#[cfg(not(target_arch = "wasm32"))]
fn arrival_queues(foreground: bool) -> (&'static std::sync::Mutex<ArrivalQueue>, &'static std::sync::Condvar) {
    if foreground { (&ARRIVED_FG, &ARRIVED_FG_READY) } else { (&ARRIVED_SPEC, &ARRIVED_SPEC_READY) }
}

/// Takes the next bounded batch from `q`: stale-generation arrivals are dropped, then
/// the highest priority class first (oldest sequence within a class), at most `quota`.
/// Anything past the quota stays queued (sequence order restored) for the next batch.
#[cfg(not(target_arch = "wasm32"))]
fn drain_batch(q: &mut std::collections::VecDeque<Arrival>, quota: usize, generation: u64) -> Vec<Arrival> {
    let mut i = 0;
    while i < q.len() {
        if q[i].generation != generation { q.remove(i); } else { i += 1; }
    }
    if q.is_empty() || quota == 0 { return Vec::new(); }
    let mut all: Vec<Arrival> = q.drain(..).collect();
    all.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.seq.cmp(&b.seq)));
    let take = quota.min(all.len());
    let mut rest = all.split_off(take);
    rest.sort_by_key(|a| a.seq);
    q.extend(rest);
    all
}

/// Whether `handle`'s host has permanently closed (finished/rejected: Rune drops
/// queued and later updates for it, `Shared::queue_update`/`close_host`). The queue
/// statics outlive any one app instance — same-process activity recreation keeps
/// them while the old host is replaced — so a stored handle can be closed-but-
/// present; posting to it loses the batch silently instead of applying it.
/// `#[doc(hidden)]` field chain verified in the pinned Rune sources
/// (`AppHandle::shared`, `Shared::core`, `SharedCore::is_closed`); a pin change
/// that alters it fails loudly at compile time, never silently.
#[cfg(not(target_arch = "wasm32"))]
fn handle_closed(handle: &AppHandle<State>) -> bool { handle.shared.core.is_closed() }

/// A handle a batcher may post to: present and not closed.
#[cfg(not(target_arch = "wasm32"))]
fn handle_usable(handle: Option<&AppHandle<State>>) -> bool {
    handle.is_some_and(|h| !handle_closed(h))
}

/// Whether `incoming` should replace a queue's stored `current` handle: only a
/// live incoming handle, and only over no handle, a closed handle, or the very
/// same host. A closed incoming handle (a late completion from the previous app
/// instance) never downgrades a live stored one, and a live stored one is never
/// displaced by a different live host — two live apps sharing these statics are
/// unsupported by design (single `start()`/`run()`), so last-writer freshness
/// between live hosts is deliberately not attempted.
#[cfg(not(target_arch = "wasm32"))]
fn should_take_handle(current: Option<&AppHandle<State>>, incoming: &AppHandle<State>) -> bool {
    if handle_closed(incoming) { return false; }
    match current {
        None => true,
        Some(c) => handle_closed(c) || std::sync::Arc::ptr_eq(&c.shared, &incoming.shared),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn arrived(handle: &AppHandle<State>, url: String, apply: Box<dyn FnOnce(&mut State) + Send>, priority: ImagePriority, generation: u64) {
    static BATCHERS: std::sync::Once = std::sync::Once::new();
    BATCHERS.call_once(|| {
        std::thread::spawn(|| batcher_loop(true));
        std::thread::spawn(|| batcher_loop(false));
    });
    let (queue, ready) = arrival_queues(priority.foreground());
    let mut g = queue.lock().unwrap_or_else(|e| e.into_inner());
    // A late completion from a previous (now closed) app instance must not
    // overwrite this queue's live handle with its own dead one (`should_take_handle`).
    if should_take_handle(g.handle.as_ref(), handle) { g.handle = Some(handle.clone()); }
    let at = crate::trace::enabled().then(std::time::Instant::now);
    g.q.push_back(Arrival { url, priority, generation, seq: ARRIVED_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed), apply, at });
    ready.notify_all();
}

/// Reclassifies a not-yet-applied speculative arrival for `url` into the foreground
/// queue (fresh arrival sequence, at the promoted class), so art that became visible
/// after downloading does not sit out the speculative cadence. No-op when nothing for
/// the URL is waiting, or when the promoted class is still speculative. The spec
/// queue's handle travels with the arrival when the foreground queue has no usable
/// handle yet (`should_take_handle`): this is the only foreground enqueue path that
/// does not pass through `arrived` (which sets the handle before pushing), and
/// without it a first-ever promotion — speculative completions landing before any
/// foreground one — left the FG batcher with queued work and no handle to post it
/// to. "No usable handle" includes a *closed* previous-instance handle still stored
/// in the FG queue across same-process recreation: leaving it in place would post
/// promoted batches into a dead host that drops them.
#[cfg(not(target_arch = "wasm32"))]
fn promote_arrival(url: &str, priority: ImagePriority) {
    if !priority.foreground() { return; }
    let (mut arrival, spec_handle) = {
        let mut g = ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner());
        let Some(i) = g.q.iter().position(|a| a.url == url) else { return };
        (g.q.remove(i).unwrap(), g.handle.clone())
    };
    arrival.priority = priority;
    arrival.seq = ARRIVED_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut g = ARRIVED_FG.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(spec) = &spec_handle {
        if should_take_handle(g.handle.as_ref(), spec) { g.handle = Some(spec.clone()); }
    }
    g.q.push_back(arrival);
    ARRIVED_FG_READY.notify_all();
}

/// Clears one queue's `scheduled` claim (and wakes its batcher) however the claimed
/// post leaves: created immediately when the claim is taken (see `claim_guard`),
/// then either moved into the `AppHandle::update` closure — dropping after the batch
/// applies, during unwind if an apply panics, or without running if Rune drops the
/// queued callback (closed app/host), per Rune's `Shared::push_update`/`close_host`
/// (queue-and-wake, drop-on-close) — or dropped unposted when the post is rejected
/// because the host closed between the claim and the post. Creating it *at* claim
/// time is load-bearing: a guard created only after the post decision would leave
/// `scheduled` set forever on that rejected path, wedging the queue.
/// Clearing under the queue lock and notifying there is what makes the batcher's
/// "empty or scheduled" wait safe: every transition to runnable is either an
/// enqueue/promotion/requeue (existing notifies) or this clear, and both sides hold
/// the same mutex as the condvar, so no wakeup can slip between check and wait.
#[cfg(not(target_arch = "wasm32"))]
struct ScheduledGuard { foreground: bool }

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ScheduledGuard {
    fn drop(&mut self) {
        let (queue, ready) = arrival_queues(self.foreground);
        let mut g = queue.lock().unwrap_or_else(|e| e.into_inner());
        g.scheduled = false;
        ready.notify_all();
    }
}

/// The guard for a just-taken claim: `Some` iff the claim was taken. The batcher
/// creates this immediately after claiming, before any post decision, trace call,
/// or other fallible step — every exit from that iteration (rejected post via
/// `continue`, panic, or the closure eventually ending) then drops it and clears
/// the claim exactly once. `None` (no claim taken) drops harmlessly and must never
/// clear a claim it did not take. Test seam: pure in `claimed`, no threads needed.
#[cfg(not(target_arch = "wasm32"))]
fn claim_guard(foreground: bool, claimed: bool) -> Option<ScheduledGuard> {
    // Built only when claimed: a guard made and thrown away would clear the claim as it drops.
    claimed.then(|| ScheduledGuard { foreground })
}

/// One pacing thread per arrival queue: waits for work, lets the batch window collect
/// completions that land together, takes a bounded batch, and posts one UI update that
/// applies it within a small time budget (remainder requeued at the front). The window
/// re-arms per batch, so a backlog drains at display cadence a few images at a time
/// instead of in one unbounded update after a slow frame. At most one posted update
/// per queue is pending at a time (`scheduled`, above): while one is pending the
/// batcher waits rather than posting per window, so a stalled UI thread cannot
/// accumulate a backlog of already-collected batch callbacks ahead of the frame
/// that eventually drains them (each of which would spend its own time budget in
/// that one drain turn).
#[cfg(not(target_arch = "wasm32"))]
fn batcher_loop(foreground: bool) {
    let (queue, ready) = arrival_queues(foreground);
    let window = if foreground { ARRIVED_FOREGROUND_BATCH } else { ARRIVED_AHEAD_BATCH };
    // `JASKTV_APPLY_PER_FRAME` (Astra experiment) replaces both class quotas when set;
    // `unlimited` also lifts the per-batch time budget below. Unset keeps the stock caps
    // (incl. `JASKTV_ART_APPLY_PER_FRAME` on the foreground quota).
    let apf_quota = apply_per_frame_quota();
    let quota = apf_quota.unwrap_or(if foreground { arrived_foreground_quota() } else { ARRIVED_SPEC_QUOTA });
    let budget = if apf_quota == Some(usize::MAX) {
        std::time::Duration::from_secs(3600)
    } else if foreground { ARRIVED_FOREGROUND_BUDGET } else { ARRIVED_SPEC_BUDGET };
    loop {
        let (batch, handle, claimed) = {
            let mut g = queue.lock().unwrap_or_else(|e| e.into_inner());
            // Runnable means work queued, *with a usable handle to post it to*, and
            // no callback already pending for this queue. Wakes: `arrived`/
            // `promote_arrival` (enqueue; both set the handle under this lock before
            // notifying), the requeue inside a running callback, and
            // `ScheduledGuard` clearing `scheduled` when the pending callback
            // runs/panics/is dropped — all notify this condvar under the queue lock,
            // so the check-then-wait here cannot miss a *usable-handle* transition.
            // The handle arms keep a handle-less or closed-handle queue parked on
            // this condvar instead of spin-requeueing a drained batch every window
            // (the `None` case) or posting batches into a dead host that drops
            // them (the closed case). A host closing while this thread waits needs
            // no wake of its own: the window timeout and the claim check below
            // re-read the atomic `closed` flag under this lock, fail to claim, and
            // the loop then parks here until a setter notifies.
            while g.q.is_empty() || g.scheduled || !handle_usable(g.handle.as_ref()) { g = ready.wait(g).unwrap_or_else(|e| e.into_inner()); }
            let deadline = std::time::Instant::now() + window;
            loop {
                let now = std::time::Instant::now();
                if now >= deadline { break; }
                let (g2, timeout) = ready.wait_timeout(g, deadline - now).unwrap_or_else(|e| e.into_inner());
                g = g2;
                if timeout.timed_out() { break; }
            }
            let handle = g.handle.clone();
            // A page's worth at once while the app opens; the time budget below still holds.
            let quota = if foreground && crate::startup::open() { quota.max(32) } else { quota };
            let batch = drain_batch(&mut g.q, quota, pool::generation());
            // Claim the single pending slot under the queue lock (this thread is the
            // queue's only poster; `scheduled` cannot have been set during the window
            // above, since only this thread sets it and only here). With no usable
            // handle (absent, or the host closed during the window) no claim is taken
            // and the batch is requeued below.
            let claimed = handle_usable(handle.as_ref()) && !batch.is_empty();
            if claimed { g.scheduled = true; }
            (batch, handle, claimed)
        };
        // Guard created *now*, immediately after the claim and before the batch is
        // even checked: every exit from this iteration — empty batch (no claim,
        // guard is `None`), rejected post below, panic — drops it and clears the
        // claim, so `scheduled` can never be left set without an owner.
        let scheduled_guard = claim_guard(foreground, claimed);
        if batch.is_empty() { continue; }
        if let Some(oldest) = batch.iter().filter_map(|a| a.at).min() {
            crate::trace::note_batch_wait(std::time::Instant::now().saturating_duration_since(oldest));
        }
        let Some(handle) = handle.filter(|h| !handle_closed(h)) else {
            // Rejected post: the host closed between the claim check under the lock
            // and this filter outside it (or no claim was taken). Requeue rather
            // than drop payloads; the `continue` then drops `scheduled_guard`,
            // clearing the claim and notifying — the batcher rechecks the predicate
            // under the queue lock next iteration and parks until an enqueue
            // installs a live handle, so this cannot spin and cannot wedge.
            let mut g = queue.lock().unwrap_or_else(|e| e.into_inner());
            for a in batch.into_iter().rev() { g.q.push_front(a); }
            continue;
        };
        // Guard moved into the closure (it is `Some` here: posting implies a usable
        // handle at claim time, and `closed` is a one-way latch, so the claim was
        // taken): drops when the callback finishes, unwinds, or is dropped unrun by
        // Rune — each path clears `scheduled` and wakes the batcher for the next
        // batch (see `ScheduledGuard`). Declared first inside so it outlives the
        // requeue below and clears only after it.
        handle.update(move |s, tx| {
            let _scheduled_guard = scheduled_guard;
            let start = std::time::Instant::now();
            let mut rest: Vec<Arrival> = Vec::new();
            let mut applying = true;
            let mut applied = 0u64;
            for arrival in batch {
                if applying && start.elapsed() >= budget { applying = false; }
                if applying { (arrival.apply)(s); applied += 1; } else { rest.push(arrival); }
            }
            // Pictures that filled the cards waiting for them need no rebuild.
            if s.images.arrivals_need_redraw.replace(false) { s.images.redraw_soon(tx); }
            else { tx.live_only(); tx.wake_after(std::time::Duration::from_millis(16)); }
            crate::trace::note_applied(foreground, applied);
            crate::trace::note_requeued(rest.len() as u64);
            crate::trace::note_batch_apply(start.elapsed());
            if !rest.is_empty() {
                let (queue, ready) = arrival_queues(foreground);
                let mut g = queue.lock().unwrap_or_else(|e| e.into_inner());
                for a in rest.into_iter().rev() { g.q.push_front(a); }
                ready.notify_all();
            }
        });
    }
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
pub use pool::{promote, promote_priority};

/// Pure-scheduler tests: queue selection (priority classes, FIFO within a class so newer
/// visible work cannot starve older visible work, ahead-slot gating, stale generations),
/// bounded batch draining (quota, class order, stale arrivals dropped, remainder kept),
/// promotion of a shared request state, and the worker-side preflight/backoff helpers.
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn a_tests_server_address_stays_on_its_own_thread() {
        let untouched = std::thread::spawn(base).join().unwrap();
        set_manual("http://127.0.0.1:1".into(), String::new());
        assert_eq!(base(), "http://127.0.0.1:1", "this thread uses the test's refused address");
        assert_eq!(std::thread::spawn(base).join().unwrap(), untouched, "another test thread keeps its own address");
        clear_manual();
        assert_eq!(base(), untouched, "clearing restores this thread's address");
    }

    #[test]
    fn a_refusal_note_stays_on_its_own_thread() {
        set_manual("http://10.0.0.1:7000/".into(), "old".into());
        note_answer("http://10.0.0.1:7000/s/old/api/home", Some(401));
        let first = refused().expect("this thread noted the refusal");
        std::thread::spawn(|| {
            assert_eq!(refused(), None, "another thread does not see this refusal");
            set_manual("http://127.0.0.1:1".into(), String::new());
            note_answer("http://127.0.0.1:1/api/home", Some(401));
            assert!(refused().is_some(), "its own refusal stays its own");
            clear_manual();
        }).join().unwrap();
        assert_eq!(refused(), Some(first), "another thread changing and clearing its server leaves this refusal alone");
        clear_manual();
        assert_eq!(refused(), None, "clearing this thread's server clears its own refusal");
    }

    #[test]
    fn a_server_that_turns_its_secret_down_is_known() {
        let _lock = test_lock();
        set_manual("http://10.0.0.1:7000/".into(), "old".into());
        let at = "http://10.0.0.1:7000/s/old";
        assert_eq!(refused(), None);
        note_answer(&format!("{at}/api/home"), Some(401));
        let first = refused().unwrap();
        assert!(first.server == "http://10.0.0.1:7000" && first.since > 0, "without the secret");
        note_answer(&format!("{at}/api/library"), Some(401));
        note_answer(&format!("{at}/api/library"), Some(500));
        note_answer(&format!("{at}/health"), None);
        assert_eq!(refused(), Some(first), "since the first one");
        note_answer(&format!("{at}/api/home"), None);
        assert_eq!(refused(), None, "it takes it again");
        note_answer(&format!("{at}/api/home"), Some(401));
        set_manual("http://10.0.0.1:7000".into(), "new".into());
        assert_eq!(refused(), None, "another secret");
        note_answer(&format!("{at}/api/home"), Some(401));
        note_answer("http://127.0.0.1:7391/s/x/api/home", Some(401));
        assert_eq!(refused(), None, "a late answer to the old one, and the app's own core");
        clear_manual();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_sheets_file_details_dont_hold_up_a_page() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Arc::new(std::sync::Mutex::new(held));
        for i in 0..12 {
            let held = held.clone();
            pool::get(&format!("/api/probe?k=movie%7C{i}"), Box::new(move || { let _ = held.lock().unwrap().recv(); }));
        }
        let (done, page) = std::sync::mpsc::channel();
        // Nor do pages that wait for the internet hold up what is known of another.
        let waiting: Vec<_> = (0..8).map(|i| {
            let (go, wait) = std::sync::mpsc::channel::<()>();
            if i < 3 { pool::get("/api/title/show/2", Box::new(move || { let _ = wait.recv(); })); }
            go
        }).collect();
        for path in ["/api/title/movie/1?maxHeight=1080&now=1", "/api/title/movie/1", "/api/probe?k=movie%7C1&play=1"] {
            let done = done.clone();
            pool::get(path, Box::new(move || { let _ = done.send(()); }));
            assert!(page.recv_timeout(std::time::Duration::from_secs(5)).is_ok(), "{path}");
        }
        drop((release, waiting));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn pick_all(mut entries: Vec<(ImagePriority, u64, u64)>, generation: u64, ahead_running: usize, max_ahead: usize) -> Vec<u64> {
        let mut out = Vec::new();
        while let Some(i) = pool::select_next_index(&entries, generation, ahead_running, max_ahead) {
            let (_, seq, _) = entries.remove(i);
            out.push(seq);
        }
        out
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn select_orders_by_class_then_oldest_first() {
        use ImagePriority::*;
        // Entries are (priority, seq, generation).
        let entries = vec![
            (Visible, 1, 7),
            (Visible, 2, 7),
            (Focused, 9, 7),
            (Nearby, 3, 7),
            (Speculative, 4, 7),
            (Visible, 5, 7),
        ];
        assert_eq!(pick_all(entries, 7, 0, 2), vec![9, 1, 2, 5, 3, 4]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn select_newer_visible_does_not_starve_older_visible() {
        use ImagePriority::*;
        let entries = vec![(Visible, 1, 7), (Visible, 2, 7), (Visible, 3, 7)];
        assert_eq!(pick_all(entries, 7, 0, 2), vec![1, 2, 3]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn select_blocks_speculative_when_ahead_slots_full_but_not_visible() {
        use ImagePriority::*;
        let entries = vec![(Speculative, 1, 7), (Nearby, 2, 7), (Visible, 3, 7)];
        assert_eq!(pick_all(entries, 7, 2, 2), vec![3]); // slots full: only Visible runs
        let entries = vec![(Speculative, 1, 7), (Nearby, 2, 7)];
        assert_eq!(pick_all(entries.clone(), 7, 2, 2), Vec::<u64>::new());
        assert_eq!(pick_all(entries, 7, 1, 2), vec![2, 1]); // one slot: Nearby before Speculative
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn select_never_picks_stale_generation() {
        use ImagePriority::*;
        let entries = vec![(Focused, 1, 6), (Visible, 2, 6)];
        assert_eq!(pick_all(entries, 7, 0, 2), Vec::<u64>::new());
        let entries = vec![(Focused, 1, 6), (Visible, 2, 7)];
        assert_eq!(pick_all(entries, 7, 0, 2), vec![2]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn arrival(priority: ImagePriority, generation: u64, seq: u64) -> Arrival {
        Arrival {
            url: format!("u{seq}"),
            priority,
            generation,
            seq,
            apply: Box::new(|_: &mut State| {}),
            at: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn experiment_switch_parsers_keep_stock_defaults() {
        // Worker count: only 2/4/8 override; unset/invalid/garbage keeps 8.
        assert_eq!(parse_art_workers(Some("2")), 2);
        assert_eq!(parse_art_workers(Some(" 4 ")), 4);
        assert_eq!(parse_art_workers(Some("8")), 8);
        assert_eq!(parse_art_workers(Some("3")), 8);
        assert_eq!(parse_art_workers(None), 8);
        // Ahead cap: only 0/1/2 override; the platform default passes through otherwise.
        assert_eq!(parse_art_ahead(Some("0"), 2), 0);
        assert_eq!(parse_art_ahead(Some("1"), 4), 1);
        assert_eq!(parse_art_ahead(Some("2"), 4), 2);
        assert_eq!(parse_art_ahead(Some("3"), 2), 2);
        assert_eq!(parse_art_ahead(None, 4), 4);
        // Apply-per-frame: 2/4 cap, unlimited/0 lift the cap, anything else no override.
        assert_eq!(parse_apply_per_frame(Some("2")), Some(2));
        assert_eq!(parse_apply_per_frame(Some("4")), Some(4));
        assert_eq!(parse_apply_per_frame(Some("unlimited")), Some(usize::MAX));
        assert_eq!(parse_apply_per_frame(Some("UNLIMITED")), Some(usize::MAX));
        assert_eq!(parse_apply_per_frame(Some("0")), Some(usize::MAX));
        assert_eq!(parse_apply_per_frame(Some("3")), None);
        assert_eq!(parse_apply_per_frame(None), None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn drain_batch_is_bounded_ordered_and_drops_stale() {
        use ImagePriority::*;
        let mut q: VecDeque<Arrival> = VecDeque::new();
        q.push_back(arrival(Visible, 7, 1));
        q.push_back(arrival(Focused, 7, 5));
        q.push_back(arrival(Visible, 6, 2)); // stale generation: dropped, not returned
        q.push_back(arrival(Visible, 7, 3));
        q.push_back(arrival(Visible, 7, 4));
        let batch = drain_batch(&mut q, 2, 7);
        let got: Vec<u64> = batch.iter().map(|a| a.seq).collect();
        assert_eq!(got, vec![5, 1]); // Focused first, then oldest Visible; quota bounds the batch
        let left: Vec<u64> = q.iter().map(|a| a.seq).collect();
        assert_eq!(left, vec![3, 4]); // remainder stays queued in sequence order
        let rest = drain_batch(&mut q, 4, 7);
        assert_eq!(rest.iter().map(|a| a.seq).collect::<Vec<_>>(), vec![3, 4]);
        assert!(q.is_empty());
        assert!(drain_batch(&mut q, 4, 7).is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn scheduled_guard_releases_the_pending_claim_on_drop() {
        // The guard is how a pending batch callback frees the next post whether it
        // runs, panics (unwind), or is dropped unrun by Rune; dropping it must clear
        // the queue's claim (the batcher then rechecks under the same lock).
        ARRIVED_FG.lock().unwrap_or_else(|e| e.into_inner()).scheduled = true;
        drop(ScheduledGuard { foreground: true });
        assert!(!ARRIVED_FG.lock().unwrap_or_else(|e| e.into_inner()).scheduled);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn promote_arrival_carries_spec_handle_into_handle_less_fg_queue() {
        // Regression: promotion was the one FG enqueue path that never set the FG
        // queue's handle, so a first-ever promotion (speculative completion landing
        // before any foreground one) left the FG batcher holding queued work with
        // handle `None` — it requeued and respun every batch window and applied
        // nothing until a foreground arrival happened to set the handle. The spec
        // queue's handle must travel with the promoted arrival.
        use ImagePriority::*;
        let handle: AppHandle<State> = AppHandle { shared: std::sync::Arc::new(Default::default()) };
        {
            let mut fg = ARRIVED_FG.lock().unwrap_or_else(|e| e.into_inner());
            fg.q.clear();
            fg.handle = None;
        }
        {
            let mut spec = ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner());
            spec.q.clear();
            spec.handle = Some(handle);
            spec.q.push_back(arrival(Speculative, pool::generation(), 42)); // url "u42"; current generation, so a batcher spawned by a parallel test cannot stale-drop it
        }
        promote_arrival("u42", Visible);
        let (spec_empty, fg_url, fg_priority, fg_has_handle) = {
            let spec = ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner());
            let mut fg = ARRIVED_FG.lock().unwrap_or_else(|e| e.into_inner());
            let first = fg.q.pop_front();
            let got = (spec.q.is_empty(), first.as_ref().map(|a| a.url.clone()), first.map(|a| a.priority), fg.handle.is_some());
            fg.handle = None;
            got
        };
        {
            let mut spec = ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner());
            spec.handle = None;
        }
        assert!(spec_empty);
        assert_eq!(fg_url.as_deref(), Some("u42"));
        assert_eq!(fg_priority, Some(Visible));
        assert!(fg_has_handle);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn test_handle(closed: bool) -> AppHandle<State> {
        let h: AppHandle<State> = AppHandle { shared: std::sync::Arc::new(Default::default()) };
        if closed { h.shared.core.close_host(); }
        h
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn rejected_post_releases_claim_via_claim_guard() {
        // Regression (audit §5.7 follow-up): the batcher claims `scheduled` under
        // the queue lock, then rechecks the handle outside it; a host closing in
        // between rejected the post — and previously left `scheduled` set forever
        // (no guard existed yet), wedging the queue across recreation. The guard
        // is now created at claim time (`claim_guard`), so the rejected-post
        // `continue` dropping it clears the claim. Exercised on the SPEC queue to
        // stay clear of the FG guard test above; no threads or posts involved.
        ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner()).scheduled = true; // the claim, as `batcher_loop` sets it
        {
            let guard = claim_guard(false, true);
            assert!(guard.is_some());
            // Rejected-post path: scope exit drops the guard without posting.
        }
        assert!(!ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner()).scheduled);
        // A no-claim guard is `None` and must never clear a claim it did not take.
        ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner()).scheduled = true;
        drop(claim_guard(false, false));
        assert!(ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner()).scheduled);
        ARRIVED_SPEC.lock().unwrap_or_else(|e| e.into_inner()).scheduled = false; // restore
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn handle_rules_cover_closed_host_across_recreation() {
        // Pure truth table for the handle the batchers post to: the queue statics
        // outlive one app instance, so a stored handle can be closed-but-present
        // after same-process recreation. No statics or threads involved here.
        let fresh_a = test_handle(false);
        let fresh_b = test_handle(false);
        let closed_a = test_handle(true);
        let closed_b = test_handle(true);
        // Usable = present and not closed.
        assert!(!handle_usable(None));
        assert!(handle_usable(Some(&fresh_a)));
        assert!(!handle_usable(Some(&closed_a)));
        // Take a live incoming handle over nothing, over a closed handle, and when
        // it is the same host (the ordinary same-app re-arrival).
        assert!(should_take_handle(None, &fresh_a));
        assert!(should_take_handle(Some(&closed_a), &fresh_b));
        assert!(should_take_handle(Some(&fresh_a), &fresh_a.clone()));
        // Never take a closed incoming handle (late completion from the dead
        // instance), whatever is stored.
        assert!(!should_take_handle(None, &closed_a));
        assert!(!should_take_handle(Some(&fresh_a), &closed_b));
        assert!(!should_take_handle(Some(&closed_a), &closed_b));
        // Never displace a live stored handle with a different live host.
        assert!(!should_take_handle(Some(&fresh_a), &fresh_b));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn art_apply_quota_parses_env_value_with_default_and_unlimited() {
        assert_eq!(art_apply_quota_value(None), 4); // unset: legacy default
        assert_eq!(art_apply_quota_value(Some("4")), 4);
        assert_eq!(art_apply_quota_value(Some("12")), 12);
        assert_eq!(art_apply_quota_value(Some("0")), usize::MAX); // 0 = unlimited
        assert_eq!(art_apply_quota_value(Some(" 8 ")), 8);
        assert_eq!(art_apply_quota_value(Some("many")), 4); // invalid: default
        assert_eq!(art_apply_quota_value(Some("-1")), 4);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn request_state_upgrade_is_monotonic_and_visible_at_completion() {
        let state = RequestState::new(ImagePriority::Speculative, 7);
        assert_eq!(state.priority(), ImagePriority::Speculative);
        state.upgrade(ImagePriority::Visible); // a mid-flight promotion
        assert_eq!(state.priority(), ImagePriority::Visible);
        state.upgrade(ImagePriority::Speculative); // never downgrades
        assert_eq!(state.priority(), ImagePriority::Visible);
        state.upgrade(ImagePriority::Focused);
        assert_eq!(state.priority(), ImagePriority::Focused);
        assert_eq!(state.generation(), 7);
    }

    #[test]
    fn priority_classes_from_legacy_ahead_flag() {
        assert_eq!(ImagePriority::from_ahead(true), ImagePriority::Speculative);
        assert_eq!(ImagePriority::from_ahead(false), ImagePriority::Visible);
        assert!(ImagePriority::Focused.foreground());
        assert!(!ImagePriority::Nearby.foreground());
        assert_eq!(ImagePriority::from_u8(99), ImagePriority::Speculative);
    }

    #[test]
    fn plausible_image_rejects_error_bodies_and_accepts_images() {
        assert!(!plausible_image(b""));
        assert!(!plausible_image(b"   "));
        assert!(!plausible_image(br#"{"error":"nope"}"#));
        assert!(!plausible_image(b"[1,2,3]"));
        assert!(!plausible_image(b"<!doctype html><html>404</html>"));
        assert!(!plausible_image(b"<HTML><body>nope</body></HTML>"));
        assert!(plausible_image(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>"));
        assert!(plausible_image(b"<?xml version='1.0'?><svg/>"));
        assert!(plausible_image(&[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3])); // JPEG magic
        assert!(plausible_image(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A])); // PNG magic
        assert!(plausible_image(b"RIFF....WEBPVP8 "));
        assert!(plausible_image(b"GIF89a...."));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn embedded_image_hands_core_the_img_path_and_priority() {
        let target = "http://127.0.0.1:7000/s/token/img/t/p/w500/poster.jpg#frag";
        let got = embedded_image_with(target, ImagePriority::Visible, |path, priority| {
            assert_eq!(path, "t/p/w500/poster.jpg");
            assert_eq!(priority, jasktv_core::Priority::Foreground);
            Some(vec![1, 2, 3])
        });
        assert_eq!(got, Some(vec![1, 2, 3]));
        assert!(embedded_image_with(
            "http://127.0.0.1:7000/s/token/img/t/p/w500/poster.jpg",
            ImagePriority::Speculative,
            |_, priority| {
                assert_eq!(priority, jasktv_core::Priority::Speculative);
                None
            },
        )
        .is_none());
        assert!(embedded_image_with(
            "http://127.0.0.1:7000/s/token/api/library",
            ImagePriority::Visible,
            |_, _| panic!("not an image path"),
        )
        .is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn missing_cached_image_falls_through_to_request() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = vec![0xFFu8, 0xD8, 0xFF, 0xE0, 1, 2, 3];
        let served = body.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                served.len()
            )
            .unwrap();
            stream.write_all(&served).unwrap();
        });
        let target = format!("http://{addr}/img/t/p/w500/missing.jpg");
        let state = RequestState::new(ImagePriority::Visible, pool::generation());
        let got = fetch_image_bytes_with(&state, &target, ImagePriority::Visible, |target, priority| {
            embedded_image_with(target, priority, |_, _| None)
        });
        assert_eq!(got.as_deref(), Some(&body[..]));
        server.join().unwrap();
    }

    #[test]
    fn image_key_is_stable_domain_separated_and_content_bound() {
        let a = image_key(b"poster-bytes");
        assert_eq!(a, image_key(b"poster-bytes"));
        assert_ne!(a, image_key(b"other-bytes"));
        use sha2::{Digest, Sha256};
        assert_ne!(a, <[u8; 32]>::from(Sha256::digest(b"poster-bytes"))); // domain prefix differs
    }

    #[test]
    fn retry_delay_doubles_and_caps() {
        use std::time::Duration;
        assert_eq!(retry_delay(0), Duration::from_millis(150));
        assert_eq!(retry_delay(1), Duration::from_millis(300));
        assert_eq!(retry_delay(2), Duration::from_millis(600));
        assert_eq!(retry_delay(9), Duration::from_millis(600));
    }
}
