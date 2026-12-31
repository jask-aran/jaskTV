//! jasktv-server: zedTV Server — core running at home.
//!
//! It joins your zedTV account the way a TV does (your phone approves it) and keeps a record there, so every
//! signed-in device finds it without typing an address. Today it finds copies of films and episodes through
//! Prowlarr and streams them through TorrServer; matching and caching for every device come next.
//!
//! Everything except the setup page (`/`) and `/health` needs core's access secret: as a path prefix
//! (`/s/<secret>/…`, which Stremio and players can use) or an `Authorization: Bearer <secret>` header. That includes
//! requests from this machine (see access.rs).
//! A small threaded server, no async runtime. Builds for Linux and Windows (build.sh).

mod access;
mod anime;
mod api;
mod away;
mod cache;
mod deltas;
mod discovery;
mod flight;
mod free;
mod handoff;
mod home;
mod images;
pub use images::Priority;
mod jobs;
mod library;
mod media;
mod integrations;
mod multiview;
#[allow(dead_code)]
pub mod recordings;
#[path = "recordings/routes.rs"]
mod recordings_routes;
mod update;
pub use handoff::CastItem;
mod lanpeer;
mod nearby;
mod pass;
pub mod messages;
pub mod notices;
pub use home::set_device_state;
pub use lanpeer::{on_remote_command, set_presence};
mod link;
mod device;
#[cfg(target_os = "android")]
pub use device::set_android_client;
mod logins;
mod matcher;
mod peers;
mod provider;
mod far;
pub mod faults;
mod relay;
mod rooms;
mod reminders;
mod search;
pub use jasktv_engine::codes;
/// How well a title fits what is typed: the app looks through what it already holds with the same rules.
pub use jasktv_engine::search::Query as TitleQuery;
mod services;
mod share;
mod shared;
pub use share::{act, glance, share};
mod skips;
mod torrent;
mod torrents;
pub mod typing;
mod tv;
pub use library::{on_saving, Saved, Saving};
pub use api::downloads::set_storages;
pub use api::phone_form::qr;
pub use tv::{offer_screens, on_feeding, on_film, Reader as FilmReader, screen_page, set_sound_maker, stop_feeding, toggle_feeding, Feeding, Maker as SoundMaker};

/// Recognise named intro and end-credit chapters from a player's already-open media.
pub fn chapter_skips(
    duration: f64,
    chapters: Vec<(f64, f64, String)>,
) -> (Option<[f64; 2]>, Option<[f64; 2]>) {
    skips::from_chapters(&skips::Probe { duration, chapters })
}

/// Keep speculative provider and artwork work deferred while the embedded client is playing.
pub fn note_playback() {
    skips::note_playback();
}

/// Whether the app this core runs in has a window. Without one nobody looks at the catalogue, so it isn't held in memory.
static WINDOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
pub fn set_window(open: bool) {
    WINDOW.store(open, std::sync::atomic::Ordering::SeqCst);
}
pub(crate) fn has_window() -> bool {
    WINDOW.load(std::sync::atomic::Ordering::SeqCst)
}

/// For work that is only for whoever looks at a page: waits until there is one.
pub(crate) fn wait_for_window() {
    while !has_window() {
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A server is idle nearly all its life. Its many threads would each keep a heap of their own, and large buffers would
/// stay on it once freed.
fn keep_memory_small() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" { fn mallopt(what: i32, value: i32) -> i32; }
        const ARENA_MAX: i32 = -8;
        const MMAP_THRESHOLD: i32 = -3;
        // SAFETY: two numbers, before any other thread runs.
        unsafe {
            mallopt(ARENA_MAX, 2);
            mallopt(MMAP_THRESHOLD, 256 * 1024);
        }
    }
}

/// The app has stood still for some seconds: what was freed since goes back to the system.
pub fn at_rest() {
    let _ = std::thread::Builder::new().name("jasktv-give-back".into()).spawn(give_back_memory);
}

/// Gives the system back what was freed: an allocator keeps it for later otherwise, and core is mostly idle.
pub(crate) fn give_back_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" { fn malloc_trim(pad: usize) -> i32; }
        // SAFETY: takes no pointer, and may be called at any time.
        unsafe { malloc_trim(0) };
    }
    #[cfg(windows)]
    {
        extern "system" {
            fn GetProcessHeap() -> *mut std::ffi::c_void;
            fn HeapCompact(heap: *mut std::ffi::c_void, flags: u32) -> usize;
            fn HeapSetInformation(heap: *mut std::ffi::c_void, class: i32, info: *const u32, len: usize) -> i32;
        }
        const OPTIMIZE_RESOURCES: i32 = 3;
        // Its version, and no flags.
        let info = [1u32, 0];
        // SAFETY: the process's own heap, which is there for as long as it is; no heap named means every one that can.
        unsafe {
            HeapSetInformation(std::ptr::null_mut(), OPTIMIZE_RESOURCES, info.as_ptr(), 8);
            HeapCompact(GetProcessHeap(), 0);
        }
    }
}

/// What this process has asked its allocator for, and what that holds to give it, by the size of the pieces: (up to so many
/// bytes, pieces, bytes in use), then the bytes free in between. Windows only, and it stops the others while it counts.
#[cfg(windows)]
pub(crate) fn heap_in_use() -> Value {
    #[repr(C)]
    struct Entry { data: *mut std::ffi::c_void, size: u32, overhead: u8, region: u8, flags: u16, more: [usize; 4] }
    extern "system" {
        fn GetProcessHeap() -> *mut std::ffi::c_void;
        fn GetProcessHeaps(most: u32, heaps: *mut *mut std::ffi::c_void) -> u32;
        fn HeapLock(heap: *mut std::ffi::c_void) -> i32;
        fn HeapUnlock(heap: *mut std::ffi::c_void) -> i32;
        fn HeapWalk(heap: *mut std::ffi::c_void, entry: *mut Entry) -> i32;
    }
    const STEPS: [u32; 9] = [32, 64, 128, 256, 1024, 8192, 65_536, 1 << 20, u32::MAX];
    let (mut busy, mut free, mut gaps) = ([(0u64, 0u64); 9], 0u64, 0u64);
    // The large ones by their exact size: many of one size are many of one thing.
    let mut large = [(0u32, 0u32); 1024];
    // SAFETY: the process's own heap, locked for the walk, during which nothing here allocates.
    unsafe {
        let heap = GetProcessHeap();
        if HeapLock(heap) == 0 { return Value::Null; }
        let mut e: Entry = std::mem::zeroed();
        while HeapWalk(heap, &mut e) != 0 {
            if e.flags & 4 != 0 {
                let n = STEPS.iter().position(|s| e.size <= *s).unwrap_or(8);
                busy[n].0 += 1;
                busy[n].1 += u64::from(e.size) + u64::from(e.overhead);
                if e.size >= 65_536 {
                    if let Some(l) = large.iter_mut().find(|l| l.0 == e.size || l.0 == 0) { *l = (e.size, l.1 + 1); }
                }
            } else if e.flags & 3 == 0 { free += u64::from(e.size); } else if e.flags & 2 != 0 { gaps += u64::from(e.size); }
        }
        HeapUnlock(heap);
    }
    // The other heaps, which are libraries' own: the graphics driver's and Windows'.
    let mut others = [(0u64, 0u64); 64];
    // SAFETY: each is locked for its walk; one that can't be is left out.
    unsafe {
        let mut heaps = [std::ptr::null_mut(); 64];
        let n = GetProcessHeaps(64, heaps.as_mut_ptr()).min(64) as usize;
        for (heap, sum) in heaps[..n].iter().zip(&mut others) {
            if *heap == GetProcessHeap() || HeapLock(*heap) == 0 { continue; }
            let mut e: Entry = std::mem::zeroed();
            while HeapWalk(*heap, &mut e) != 0 {
                if e.flags & 4 != 0 { sum.0 += u64::from(e.size) + u64::from(e.overhead); } else if e.flags & 3 == 0 { sum.1 += u64::from(e.size); }
            }
            HeapUnlock(*heap);
        }
    }
    large.sort_by_key(|l| std::cmp::Reverse(u64::from(l.0) * u64::from(l.1)));
    let mb = |b: u64| (b as f64 / 104_857.6).round() / 10.0;
    json!({ "others": others.iter().filter(|o| o.0 + o.1 > 100_000).map(|o| (mb(o.0), mb(o.1))).collect::<Vec<_>>(), "usedMb": mb(busy.iter().map(|b| b.1).sum()), "freeMb": mb(free), "givenBackMb": mb(gaps), "large": large[..24].iter().filter(|l| l.0 > 0).collect::<Vec<_>>(),
        "sizes": STEPS.iter().zip(busy).map(|(s, (n, b))| json!([s, n, mb(b)])).collect::<Vec<_>>() })
}
#[cfg(not(windows))]
pub(crate) fn heap_in_use() -> Value { Value::Null }

/// A page first-view key, matching the API's own cache key.
pub fn view_key(parts: &[&str], query: &[(&str, &str)]) -> String {
    cache::key(parts, query)
}

/// Read a saved first view straight from disk (embedded client startup path, no core round trip).
/// A cached library view carries account watch state (watching/watchlist); while the saved core
/// state is not a complete sign-in those account-shaped arrays are stripped, so restored app data
/// or a previous account's cache cannot paint a watchlist on a signed-out TV. The media-server
/// `owned` list, which does not depend on the account, stays available for the first paint.
pub fn cached_view(base_dir: &std::path::Path, key: &str) -> Option<String> {
    let whose = api::profiles::view_of(key.to_string(), &link::saved_profile(&base_dir.join("jasktv-core-state.json")));
    let text = cache::read_view_json(&base_dir.join("cache").join("api").join("views"), &whose)?;
    if !key.starts_with("library")
        || link::saved_signed_in(&base_dir.join("jasktv-core-state.json"))
    {
        return Some(text);
    }
    let mut v: Value = serde_json::from_str(&text).ok()?;
    if let Some(o) = v.as_object_mut() {
        o.remove("watching");
        o.remove("watchlist");
    }
    serde_json::to_string(&v).ok()
}

/// The image cache of the core this process runs, once `serve` has made it.
static IMAGES: std::sync::OnceLock<std::sync::Weak<images::Images>> = std::sync::OnceLock::new();

/// Read a cached `/img/...` path from the core this process runs without downloading a miss.
/// A hit does what an HTTP image hit does: records the access with `priority` and touches an old
/// foreground file's mtime, so pruning keeps artwork the app read directly. None when no core is
/// running here, the path is refused, or the file is absent (the caller then asks the server).
pub fn cached_image(path: &str, priority: Priority) -> Option<Vec<u8>> {
    let (file, _) = IMAGES.get()?.upgrade()?.cached(path, priority)?;
    std::fs::read(file).ok()
}

/// Fingerprints of already-decoded mono 8 kHz audio, for a client tapping its own playback.
pub fn audio_prints(pcm: &[f32]) -> Vec<u32> {
    skips::prints_of(pcm)
}

mod guides;
pub mod guide_marks;
mod meta;

use link::{Link, Status};
use search::Search;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Request, Response, Server};

/// Read from jasktv-core.json beside the binary (or the path given as the first argument), then JASKTV_* variables.
#[derive(Deserialize, Clone, Default)]
#[serde(default)]
pub struct Config {
    /// Where core listens, e.g. "0.0.0.0:7000".
    pub listen: String,
    /// The zedTV account server, to sign core in to your account. Blank: core runs on its own.
    pub account_server: String,
    /// Prowlarr's address and API key (Prowlarr: Settings → General → API Key).
    pub prowlarr_url: String,
    pub prowlarr_key: String,
    /// How core reaches TorrServer, usually on the same machine.
    pub torrserver_url: String,
    /// How players reach TorrServer. Blank: the host the device used to reach core, on TorrServer's port.
    pub torrserver_public_url: String,
    /// The most releases returned for one title.
    pub max_results: usize,
    /// Services core installs and runs itself: "torrserver", "prowlarr" (see `jasktv-core setup`).
    pub services: Vec<String>,
    /// Disk for torrent data TorrServer keeps (GB, default 10), and for posters and backdrops (GB, default 2).
    pub torrent_cache_gb: f64,
    pub image_cache_gb: f64,
    /// "full" (default): everything, on an always-on machine at home. "helper": matching, lists, the guide and posters
    /// for when the home core is off (a VPS, say): no torrents, no streaming, no home-network discovery, no services.
    pub role: String,
    /// Addresses devices should reach core on (e.g. its Tailscale address). Empty: the address it listens on, when
    /// that's a specific one, else this machine's LAN address.
    pub advertise: Vec<String>,
    /// An https:// address that reaches core from anywhere (e.g. a Cloudflare Tunnel to a helper on a VPS).
    pub public_url: String,
    /// Where core keeps the films and episodes it downloads for the home network. Blank: "library" beside core.
    pub library_dir: String,
}

/// The startup script: runs the server, and again when an update asked for a restart (restart.flag).
pub const RUN_CORE_CMD: &str = "@echo off\r\ncd /d \"%~dp0\"\r\n:run\r\njasktv-core.exe 1>> core.log 2>&1\r\nif exist restart.flag (del restart.flag & goto run)\r\n";

/// Where core keeps its config, state and caches: beside the executable, or the folder `embedded` was given.
static BASE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Temporary Phase-2 footprint diagnostic: the client's staged launch stage.
/// Resolution, in order: an explicit `set_stage` override (the embedded client passes the
/// stage it resolved itself, which on Android may come from the `debug.jasktv.stage`
/// system property rather than this process's env), then `JASKTV_CORE_STAGE`, then
/// `JASKTV_STAGE`; unset/anything else is `h` (stock). Only the embedded core acts on it
/// (see `api::Api::rebuild` and the warm pass): F suppresses the catalogue rebuild,
/// G rebuilds but warms only with `JASKTV_WARM=1`, H is stock. A standalone core never
/// calls `set_stage` and never suppresses anything, so its env behaviour is unchanged.
static STAGE_OVERRIDE: std::sync::OnceLock<char> = std::sync::OnceLock::new();
static STAGE_ENV: std::sync::OnceLock<char> = std::sync::OnceLock::new();

fn parse_stage_char(c: char) -> char {
    match c {
        'a'..='h' => c,
        'A'..='H' => c.to_ascii_lowercase(),
        _ => 'h',
    }
}

/// Pure stage resolution, split out so the precedence can be unit-tested without touching
/// the process-wide locks above. The first non-empty env value wins, even when invalid
/// (an invalid core stage reads as stock `h`, it does not fall through to `JASKTV_STAGE`).
fn resolve_stage(
    override_stage: Option<char>,
    core_env: Option<&str>,
    stage_env: Option<&str>,
) -> char {
    if let Some(c) = override_stage {
        return parse_stage_char(c);
    }
    for raw in [core_env, stage_env] {
        if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            return parse_stage_char(s.chars().next().unwrap());
        }
    }
    'h'
}

/// Records the hosting client's diagnostic stage for this (embedded) core, ahead of the
/// env resolution in `stage`. The first call wins and later calls are ignored, so calling
/// it again with the same stage is a no-op (idempotent) and a raced different stage can
/// never flip the core mid-launch. Stock launches do not call this at all.
pub fn set_stage(c: char) {
    let _ = STAGE_OVERRIDE.set(parse_stage_char(c));
}

pub fn stage() -> char {
    if let Some(c) = STAGE_OVERRIDE.get() {
        return *c;
    }
    *STAGE_ENV.get_or_init(|| {
        let core_env = std::env::var("JASKTV_CORE_STAGE").ok();
        let stage_env = std::env::var("JASKTV_STAGE").ok();
        resolve_stage(None, core_env.as_deref(), stage_env.as_deref())
    })
}

/// Whether the warm pass may run at this stage: stock H always; G only with `JASKTV_WARM=1`;
/// every other stage never (callers still check `in_app`, so a standalone core is unaffected).
pub(crate) fn warm_allowed() -> bool {
    stage() == 'h'
        || (stage() == 'g' && std::env::var("JASKTV_WARM").is_ok_and(|v| v.trim() == "1"))
}

#[cfg(test)]
mod stage_tests {
    use super::{account_server_for_log, resolve_stage};

    #[test]
    fn account_server_for_log_keeps_host_and_drops_secrets() {
        assert_eq!(
            account_server_for_log("https://jasktv-account-staging.example.workers.dev"),
            "https://jasktv-account-staging.example.workers.dev"
        );
        assert_eq!(
            account_server_for_log("https://user:pass@example.test:8443acct/?token=secret#frag"),
            "https://example.test:8443acct/"
        );
        assert_eq!(account_server_for_log("  example.test/acct  "), "example.test/acct");
        assert_eq!(account_server_for_log("https://example.test"), "https://example.test");
    }

    #[test]
    fn stage_override_wins_and_normalizes() {
        // The embedded client's explicitly passed stage beats both env vars.
        assert_eq!(resolve_stage(Some('F'), Some("g"), Some("a")), 'f');
        assert_eq!(resolve_stage(Some('g'), None, None), 'g');
        // An invalid override normalizes to stock rather than falling through to env.
        assert_eq!(resolve_stage(Some('x'), Some("g"), None), 'h');
    }

    #[test]
    fn stage_env_precedence_and_default() {
        assert_eq!(resolve_stage(None, Some("G"), Some("a")), 'g');
        // An empty core env does not shadow `JASKTV_STAGE`.
        assert_eq!(resolve_stage(None, Some("  "), Some("E")), 'e');
        // A present-but-invalid core env reads as stock; it does not fall through.
        assert_eq!(resolve_stage(None, Some("z"), Some("e")), 'h');
        assert_eq!(resolve_stage(None, None, Some("D")), 'd');
        assert_eq!(resolve_stage(None, None, None), 'h');
    }

    #[test]
    fn cached_library_view_strips_account_watch_state_when_signed_out() {
        use super::cached_view;
        let dir = std::env::temp_dir().join(format!(
            "jasktv-cached-view-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let cache = super::cache::ViewCache::new(dir.join("cache").join("api").join("views"));
        let key = "library?language=en&maxHeight=1080";
        cache.put(
            key,
            &serde_json::json!({
                "watching": [{ "key": "w1" }],
                "owned": [{ "title": "Library title" }],
                "watchlist": [{ "title": "Foundation" }]
            }),
        );
        let mut text = None;
        for _ in 0..100 {
            if let Some(t) = cached_view(&dir, key) {
                text = Some(t);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let v: serde_json::Value =
            serde_json::from_str(&text.expect("cached view written")).unwrap();
        assert!(
            v["watchlist"].is_null() && v["watching"].is_null(),
            "account watch state is not painted signed out"
        );
        assert_eq!(
            v["owned"][0]["title"], "Library title",
            "media-server library still preloads"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

pub fn base_dir() -> std::path::PathBuf {
    if let Some(b) = BASE.get() {
        return b.clone();
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| ".".into())
}

/// Runs core inside the calling app (the desktop client), so it works with no server anywhere: its data in `dir`,
/// listening on this machine only (127.0.0.1, a free port), without services (Prowlarr, TorrServer).
/// Only the sealed device link is announced on the home network. Returns its address with this launch's token in it,
/// e.g. `http://127.0.0.1:52144/s/<token>`: other programs and websites on this machine can reach the port, not use it.
/// Keep it out of logs.
pub fn embedded(dir: std::path::PathBuf) -> Result<String, String> {
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    BASE.set(dir)
        .map_err(|_| "core is already running in this app".to_string())?;
    let mut cfg = load_config(None, true);
    cfg.listen = "127.0.0.1:0".into();
    // On a computer it can search for torrents, with Prowlarr; it plays them itself.
    cfg.services.retain(|s| s == "prowlarr" && !cfg!(target_os = "android"));
    cfg.advertise.clear();
    let server = Server::http(&cfg.listen).map_err(|e| format!("listen on this machine: {e}"))?;
    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .ok_or("no local port")?;
    cfg.listen = format!("127.0.0.1:{port}");
    let server = Arc::new(server);
    let token = jasktv_engine::crypto::random_secret(24);
    let address = format!("http://127.0.0.1:{port}/s/{token}");
    if stage() != 'h' {
        eprintln!(
            "jasktv-core: stage {} diagnostic embedded core (warm {}, catalogue {})",
            stage(),
            if warm_allowed() { "on" } else { "off" },
            if matches!(stage(), 'a'..='f') {
                "suppressed"
            } else {
                "rebuild"
            }
        );
    }
    std::thread::Builder::new()
        .name("jasktv-core".into())
        .spawn(move || serve(cfg, server, port, Some(token)))
        .map_err(|e| e.to_string())?;
    Ok(address)
}

/// This machine's LAN address (the source address a UDP socket would use to leave the network).
fn lan_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .ok()
        .and_then(|u| {
            u.connect("8.8.8.8:80")
                .ok()
                .and_then(|_| u.local_addr().ok())
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".into())
}

/// A list, sent only when it differs from the copy the asker holds (`If-None-Match` with its `ETag`, here the sha256 of
/// its bytes) and gzipped for whoever takes that. A provider's lists run to 75 MB each, compress several times over,
/// and are often the same as six hours ago; your own files' list is asked for every few seconds.
fn respond_list(
    request: tiny_http::Request,
    body: impl std::io::Read,
    len: Option<usize>,
    sha256: Option<&str>,
    mut headers: Vec<tiny_http::Header>,
) -> std::io::Result<()> {
    let asked = |name: &'static str| {
        request
            .headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str().to_string())
            .unwrap_or_default()
    };
    headers.push(header("Vary", "Accept-Encoding"));
    if let Some(hex) = sha256 {
        // Weak: the same list whether or not it travels gzipped.
        headers.push(header("ETag", &format!("W/\"{hex}\"")));
        let holds = |t: &str| t.trim().trim_start_matches("W/").trim_matches('"') == hex;
        if asked("If-None-Match").split(',').any(holds) {
            return request.respond(Response::new(304.into(), headers, std::io::empty(), Some(0), None));
        }
    }
    if asked("Accept-Encoding").split(',').any(|e| e.trim().split(';').next() == Some("gzip")) {
        headers.push(header("Content-Encoding", "gzip"));
        let body = std::io::BufReader::with_capacity(1 << 16, body);
        let body = flate2::read::GzEncoder::new(body, flate2::Compression::fast());
        return request.respond(Response::new(200.into(), headers, body, None, None));
    }
    request.respond(Response::new(200.into(), headers, body, len, None))
}

/// The body of a list asked for with `Accept-Encoding: gzip`, unpacked.
fn list_body(response: ureq::Response) -> Box<dyn std::io::Read + Send> {
    let gzipped = response.header("Content-Encoding") == Some("gzip");
    let body = response.into_reader();
    if gzipped {
        Box::new(flate2::read::GzDecoder::new(body))
    } else {
        body
    }
}

/// Where TorrServer is when nobody said so.
const TORRSERVER_HERE: &str = "http://127.0.0.1:8090";

fn load_config(arg: Option<String>, embedded: bool) -> Config {
    let path = arg
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| base_dir().join("jasktv-core.json"));
    // An empty file is a seed write a crash interrupted (the client now writes it atomically, but a
    // zero-byte file from before must not be fatal): it means defaults, not a parse error. Embedded,
    // a malformed or unreadable config also means defaults — `fail` exits the process, which would
    // kill the host app and, with the file still bad, loop on every relaunch. Standalone keeps the
    // hard failure, where exiting with a clear message is the right behaviour.
    let bad = |e: &dyn std::fmt::Display| -> Config {
        if embedded {
            eprintln!(
                "jasktv-server: config {}: {e}; using defaults",
                path.display()
            );
            Config::default()
        } else {
            fail(&format!("config {}: {e}", path.display()))
        }
    };
    let mut c: Config = match std::fs::read_to_string(&path) {
        Ok(text) if text.trim().is_empty() => {
            eprintln!(
                "jasktv-server: config {} is empty; using defaults",
                path.display()
            );
            Config::default()
        }
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| bad(&e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(e) => bad(&e),
    };
    let env = |name: &str, into: &mut String| {
        if let Ok(v) = std::env::var(name) {
            if !v.trim().is_empty() {
                *into = v.trim().to_string();
            }
        }
    };
    env("JASKTV_LISTEN", &mut c.listen);
    env("JASKTV_ACCOUNT_SERVER", &mut c.account_server);
    env("JASKTV_PROWLARR_URL", &mut c.prowlarr_url);
    env("JASKTV_PROWLARR_KEY", &mut c.prowlarr_key);
    env("JASKTV_TORRSERVER_URL", &mut c.torrserver_url);
    env("JASKTV_TORRSERVER_PUBLIC_URL", &mut c.torrserver_public_url);
    if c.listen.is_empty() {
        c.listen = "0.0.0.0:7000".into();
    }
    // One kind of server: an old "helper" config is read as a full one.
    c.role = "full".into();
    if c.advertise.is_empty() {
        if let Some((host, _)) = c.listen.rsplit_once(':') {
            let host = host.trim_matches(|ch| ch == '[' || ch == ']');
            if host != "0.0.0.0" && host != "::" && !host.is_empty() {
                c.advertise.push(host.to_string());
            }
        }
    }
    if c.torrserver_url.is_empty() {
        c.torrserver_url = TORRSERVER_HERE.into();
    }
    if c.max_results == 0 {
        c.max_results = 30;
    }
    if c.torrent_cache_gb <= 0.0 {
        c.torrent_cache_gb = 10.0;
    }
    if c.image_cache_gb <= 0.0 {
        c.image_cache_gb = 2.0;
    }
    for url in [
        &mut c.account_server,
        &mut c.prowlarr_url,
        &mut c.torrserver_url,
        &mut c.torrserver_public_url,
    ] {
        while url.ends_with('/') {
            url.pop();
        }
    }
    c
}

fn fail(message: &str) -> ! {
    eprintln!("jasktv-server: {message}");
    std::process::exit(1)
}

/// The account server URL as it may appear in the startup log: trimmed, with any
/// userinfo (`user:pass@`), query and fragment removed, so a configured URL can
/// never leak credentials or tokens into the log. Scheme, host, port and path
/// are kept (staging vs production is usually visible in the host alone). Pure.
fn account_server_for_log(url: &str) -> String {
    let url = url.trim().split(['?', '#']).next().unwrap_or("");
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.rsplit('@').next().unwrap_or(url).to_string();
    };
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, String::new()),
    };
    let host = authority.rsplit('@').next().unwrap_or(authority);
    format!("{scheme}://{host}{path}")
}

struct Core {
    account_panel: String,
    listen: String,
    tickets: access::Tickets,
    /// The names this server is configured under (public_url, advertise), for access::known_host.
    hosts: Vec<String>,
    shared: Arc<shared::Shared>,
    guides: Arc<guides::Guides>,
    status_now: std::sync::atomic::AtomicBool,
    search: Search,
    link: Arc<Link>,
    provider: Arc<provider::Provider>,
    matcher: Arc<matcher::Matcher>,
    services: Arc<services::Services>,
    lan: Arc<lanpeer::LanPeer>,
    tv: tv::Receivers,
    images: Arc<images::Images>,
    meta: Arc<meta::Meta>,
    /// AniList, asked by one queue for the whole of core.
    anime: Arc<anime::Anime>,
    library: Option<Arc<library::Library>>,
    media: Option<Arc<media::Media>>,
    api: Arc<api::Api>,
}

/// Windows hands a program's open handles to the programs it starts. Core's output is usually core.log, and services
/// started with it kept the file open after core stopped, so the next core couldn't write it and failed to start.
#[cfg(windows)]
fn keep_output_to_core() {
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut core::ffi::c_void;
        fn SetHandleInformation(handle: *mut core::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    for which in [-11i32 as u32, -12i32 as u32] {
        // standard output, standard error
        unsafe {
            SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// The `jasktv-core` command: the home server, or one of its subcommands.
pub fn cli() {
    keep_memory_small();
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    // `jasktv-core media-guess <folder> <movies|shows>`: what the library would make of each file's name.
    {
        let a: Vec<String> = std::env::args().collect();
        if a.get(1).map(String::as_str) == Some("media-guess") {
            let root = std::path::PathBuf::from(&a[2]);
            let mut out = Vec::new();
            media::walk_pub(&root, &mut out);
            for (p, _) in out {
                let g = media::guess(&p, &root, a.get(3).map(String::as_str) == Some("shows"));
                println!(
                    "{:<40} {:?} S{:?}E{:?}  <- {}",
                    g.0,
                    g.1,
                    g.2,
                    g.3,
                    p.strip_prefix(&root).unwrap_or(&p).display()
                );
            }
            return;
        }
        // `jasktv-core skips <file>…`: finds intros and credits in these files, as neighbouring episodes.
        if a.get(1).map(String::as_str) == Some("skips") {
            skips::cli(&a[2..]);
            return;
        }
    }
    #[cfg(windows)]
    keep_output_to_core();
    let mut args = std::env::args().skip(1).peekable();
    let command = match args.peek().map(String::as_str) {
        Some(
            "login" | "logout" | "new-secret" | "secret" | "pair-code" | "dashboard" | "compare-matches"
            | "copy-from" | "peers" | "setup" | "update-services" | "install-service"
            | "start-service" | "stop-service" | "restart-service" | "uninstall-service",
        ) => args.next(),
        _ => None,
    };
    let cfg = load_config(
        if matches!(
            command.as_deref(),
            Some("compare-matches" | "copy-from" | "peers")
        ) {
            None
        } else {
            args.next()
        },
        false,
    );
    let port: u16 = cfg
        .listen
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse().ok())
        .unwrap_or(7000);
    if matches!(command.as_deref(), Some("setup" | "update-services")) {
        let update = command.as_deref() == Some("update-services");
        let names = if cfg.services.is_empty() {
            vec!["torrserver".to_string(), "prowlarr".to_string()]
        } else {
            cfg.services.clone()
        };
        if !update {
            write_config_services(&names);
        }
        let services = services::Services::new(base_dir().join("services"), &names, 0);
        if let Err(e) = services.install(update) {
            fail(&e);
        }
        eprintln!(
            "\nDone. Start core (or restart it) and it runs {}.",
            names.join(" and ")
        );
        eprintln!(
            "Then add your indexers in Prowlarr: http://<this machine>:{}/ (Indexers → Add).",
            services::PROWLARR_PORT
        );
        eprintln!("To start core with this machine: jasktv-core install-service");
        return;
    }
    if command.as_deref() == Some("install-service") {
        install_service(&cfg.role);
        return;
    }
    if matches!(
        command.as_deref(),
        Some("start-service" | "stop-service" | "restart-service" | "uninstall-service")
    ) {
        service_ctl(command.as_deref().unwrap());
        return;
    }
    if let Some(command) = command {
        let link = Link::load(
            base_dir().join("jasktv-core-state.json"),
            &cfg.account_server,
            port,
            &cfg.role,
            cfg.advertise.clone(),
        );
        if command == "peers" {
            match peers::browse(std::time::Duration::from_secs(6)) {
                Ok(list) => {
                    for p in list {
                        println!("{} {}", p.device, p.addr)
                    }
                }
                Err(e) => fail(&e),
            }
            return;
        }
        if command == "copy-from" {
            let addr = args
                .next()
                .and_then(|a| a.parse().ok())
                .unwrap_or_else(|| fail("usage: copy-from <ip:port>"));
            let link_ = link.clone();
            let provider = provider::Provider::new(
                base_dir().join("cache").join("provider"),
                link.clone(),
                true,
            );
            let m = matcher::Matcher::new(
                base_dir().join("cache").join("core.db"),
                link.clone(),
                provider,
                false,
            )
            .unwrap_or_else(|e| fail(&e));
            link_.catch_up_now();
            for source in m_sources(&link_) {
                match link_.copy_from(None, addr, &source, |chunk| {
                    m.import_chunk(&source, chunk, false)
                }) {
                    Ok((found, added)) => eprintln!(
                        "jasktv-core: {source:.8}…: {} {added} new rows",
                        if found {
                            "copied,"
                        } else {
                            "that device doesn't have it;"
                        }
                    ),
                    Err(e) => eprintln!("jasktv-core: {e}"),
                }
            }
            return;
        }
        if command == "compare-matches" {
            compare_matches(link, args.collect());
            return;
        }
        if command == "secret" {
            println!("{}", link.access_secret());
            return;
        }
        if command == "pair-code" {
            // Ask the running server, so the code it holds is the code printed.
            match ureq::Agent::new()
                .post(&format!("http://127.0.0.1:{port}/admin/pair-code"))
                .set("Accept", "application/json")
                .set("Authorization", &format!("Bearer {}", link.access_secret()))
                .send_string("")
            {
                Ok(r) => {
                    let v: Value = serde_json::from_reader(r.into_reader()).unwrap_or(Value::Null);
                    println!(
                        "Pairing code: {} (enter it on the client within 5 minutes)",
                        v["code"].as_str().unwrap_or("?")
                    );
                }
                Err(e) => fail(&format!(
                    "couldn't reach core on this machine ({e}); is it running?"
                )),
            }
            return;
        }
        if command == "dashboard" {
            match ureq::Agent::new()
                .post(&format!("http://127.0.0.1:{port}/admin/open-link"))
                .set("Authorization", &format!("Bearer {}", link.access_secret()))
                .send_string("")
            {
                Ok(r) => {
                    let v: Value = serde_json::from_reader(r.into_reader()).unwrap_or(Value::Null);
                    println!(
                        "http://localhost:{port}{} (opens the dashboard once, within a minute; the browser stays signed in)",
                        v["path"].as_str().unwrap_or("/")
                    );
                }
                Err(e) => fail(&format!(
                    "couldn't reach core on this machine ({e}); is it running?"
                )),
            }
            return;
        }
        if command == "new-secret" {
            link.new_secret();
            eprintln!("jasktv-core: new access secret saved; restart core so devices get it");
            return;
        }
        let result = if command == "login" {
            // Email, then password, one per line on standard input (typed, or piped from a file).
            eprint!("Email and password for your zedTV account, one per line:\n");
            let mut lines = std::io::stdin().lines().map_while(Result::ok);
            let email = lines.next().unwrap_or_default();
            let password = lines.next().unwrap_or_default();
            if email.trim().is_empty() || password.is_empty() {
                fail("no email or password given");
            }
            link.login(email.trim(), &password)
                .map(|email| format!("signed in as {email}; core's record is in your account"))
        } else {
            link.logout()
                .map(|_| "signed out; core has left your account".to_string())
        };
        match result {
            Ok(m) => {
                eprintln!("jasktv-core: {m}");
                return;
            }
            Err(e) => fail(&e),
        }
    }
    let server = Arc::new(
        Server::http(&cfg.listen)
            .unwrap_or_else(|e| fail(&format!("listen on {}: {e}", cfg.listen))),
    );
    serve(cfg, server, port, None);
}

/// Starts core's work and answers requests on `server`. The home server waits here for ever; an embedded core
/// (`launch_token`: the token its app uses) returns once its workers are running.
fn serve(cfg: Config, server: Arc<Server>, port: u16, launch_token: Option<String>) {
    api::addons::hold_core_port(port);
    let embedded = launch_token.is_some();
    let link = Link::load(
        base_dir().join("jasktv-core-state.json"),
        &cfg.account_server,
        port,
        &cfg.role,
        cfg.advertise.clone(),
    );
    link.set_public_url(cfg.public_url.trim_end_matches('/'));
    if let Some(token) = launch_token {
        link.set_in_app(token);
    }
    eprintln!(
        "jasktv-core {} listening on {}",
        env!("CARGO_PKG_VERSION"),
        cfg.listen
    );
    if !cfg.account_server.trim().is_empty() {
        // Names only which account server the embedded/standalone core joined
        // (staging vs production): scheme + host (+ path), never credentials,
        // query secrets or tokens that a configured URL might carry.
        eprintln!("jasktv-core: account server {}", account_server_for_log(&cfg.account_server));
    }
    eprintln!("  setup page: http://<this machine>:{port}/");
    eprintln!("  access secret: `jasktv-core secret` prints it (for Stremio: http://<this machine>:{port}/s/<secret>/manifest.json)");
    if cfg.role == "full"
        && (cfg.prowlarr_url.is_empty() || cfg.prowlarr_key.is_empty())
        && !cfg.services.iter().any(|s| s == "prowlarr")
    {
        eprintln!("  Prowlarr isn't set (run `jasktv-core setup`, or set prowlarr_url and prowlarr_key): searches will find nothing");
    }
    if cfg.account_server.is_empty() {
        eprintln!("  account_server isn't set: core won't join your zedTV account");
    }
    {
        let link = link.clone();
        std::thread::spawn(move || link.run());
    }
    let provider = provider::Provider::new(
        base_dir().join("cache").join("provider"),
        link.clone(),
        cfg.role == "full",
    );
    // The provider, matcher and guides also run signed out, on whatever playlists this core holds locally:
    // signing in is optional, it only turns local records into synced ones.
    {
        let p = provider.clone();
        std::thread::spawn(move || p.run());
        let p = provider.clone();
        std::thread::spawn(move || p.run_slots());
    }
    let matcher = matcher::Matcher::new(
        base_dir().join("cache").join("core.db"),
        link.clone(),
        provider.clone(),
        cfg.role == "full",
    )
    .unwrap_or_else(|e| fail(&format!("can't open its database: {e}")));
    let shared = shared::Shared::new(
        link.clone(),
        matcher.clone(),
        provider.clone(),
        base_dir().join("cache"),
    );
    let guides = guides::Guides::new(
        link.clone(),
        matcher.clone(),
        provider.clone(),
        base_dir().join("cache").join("guides"),
    );
    {
        let g = guides.clone();
        std::thread::spawn(move || g.run());
    }
    {
        let matcher = matcher.clone();
        std::thread::spawn(move || matcher.run());
        // Who builds the account's match table, its snapshots, and copying it when another core builds.
        // Signed out it just leaves may_match on locally (see Shared::claim).
        let shared = shared.clone();
        std::thread::spawn(move || shared.run());
    }
    // An app that is a server too: opened first, so its devices hear of it at once.
    let on_network = if embedded && share::wanted() { share::open() } else { None };
    if let Some((_, port)) = &on_network {
        link.set_share_port(*port);
        api::addons::hold_core_port(*port);
    }
    let http_base = if cfg.listen.starts_with("0.0.0.0:") {
        cfg.listen
            .rsplit(':')
            .next()
            .map(|p| format!("http://{}:{p}", lan_ip()))
    } else if cfg.listen.starts_with("127.") || cfg.listen.starts_with("localhost") {
        None
    } else {
        Some(format!("http://{}", cfg.listen))
    };
    let lan = lanpeer::LanPeer::new(link.clone(), matcher.clone(), http_base);
    // A helper isn't on the home network: no announcing, no device links.
    if !cfg.account_server.is_empty() && cfg.role == "full" {
        let lan = lan.clone();
        std::thread::spawn(move || lan.run());
    }
    let services = services::Services::new(
        base_dir().join("services"),
        &cfg.services,
        (cfg.torrent_cache_gb * 1e9) as u64,
    );
    let services = Arc::new(if embedded { services.when_needed() } else { services });
    let images = Arc::new(images::Images::new(
        base_dir().join("cache").join("images"),
        (cfg.image_cache_gb * 1e9) as u64,
    ));
    let _ = IMAGES.set(Arc::downgrade(&images));
    {
        let services = services.clone();
        std::thread::spawn(move || services.run());
    }
    let library = Some(Arc::new(library::Library::new(
        if cfg.library_dir.is_empty() {
            base_dir().join("library")
        } else {
            cfg.library_dir.clone().into()
        },
    )));
    if let Some(l) = &library {
        eprintln!("  library: {}", l.dir().display());
    }
    let media = library
        .as_ref()
        .map(|l| Arc::new(media::Media::new(l.dir())));
    // Read beside the rest: Home's pictures come through here, and don't wait for it.
    if let Some(m) = media.clone() {
        std::thread::spawn(move || m.open());
    }
    let account_panel = if cfg.account_server.is_empty() {
        String::new()
    } else {
        format!("{}/panel/", cfg.account_server.trim_end_matches('/'))
    };
    let core = Arc::new(Core {
        account_panel,
        shared,
        guides,
        status_now: std::sync::atomic::AtomicBool::new(false),
        listen: cfg.listen.clone(),
        tickets: Default::default(),
        hosts: cfg
            .advertise
            .iter()
            .chain([&cfg.public_url])
            .filter(|h| !h.is_empty())
            .cloned()
            .collect(),
        search: Search::new(cfg, services.clone()),
        link,
        provider,
        matcher,
        services,
        lan,
        tv: Default::default(),
        images,
        meta: Arc::new(meta::Meta::new(base_dir().join("cache").join("meta"))),
        anime: anime::Anime::new(base_dir().join("cache").join("meta").join("anilist")),
        library,
        media,
        api: api::Api::new(base_dir().join("cache").join("api")),
    });
    core.api.hold(&core);
    {
        let core = core.clone();
        std::thread::spawn(move || core.api.clone().run(core));
    }
    recordings_routes::start(&core);
    logins::start(&core);
    tv::start(&core);
    home::start(&core);
    share::known(&core);
    if let Some(l) = core.library.clone() {
        let link = core.link.clone();
        *l.own_token.lock().unwrap() = Some(Box::new(move |url| link.token_for(url)));
        // A finished download is scanned in at once, so it's one of your files on every device.
        let weak = Arc::downgrade(&core);
        *l.on_done.lock().unwrap() = Some(Box::new(move || {
            if let Some(c) = weak.upgrade() {
                std::thread::spawn(move || { c.keep_downloads(); c.scan_media() });
            }
        }));
        let weak = Arc::downgrade(&core);
        *l.address.lock().unwrap() = Some(Box::new(move |item| api::downloads::address(&*weak.upgrade()?, item)));
        let weak = Arc::downgrade(&core);
        *l.servers.lock().unwrap() = Some(Box::new(move || weak.upgrade().map(|c| api::downloads::servers(&c)).unwrap_or_default()));
        {
            // Those from before are among your files from the start.
            let core = core.clone();
            std::thread::spawn(move || core.keep_downloads());
            let l = l.clone();
            let _ = std::thread::Builder::new().name("core-copy".into()).spawn(move || l.send_all());
        }
        let weak = Arc::downgrade(&core);
        *l.may.lock().unwrap() = Some(Box::new(move |item| match weak.upgrade() {
            Some(core) => api::may_save(&core, item.source_key.as_deref(), &item.source),
            None => library::May::Wait,
        }));
        std::thread::spawn(move || l.run());
    }
    // Your own media: scanned at start and every half hour (new files appear on their own).
    // On embedded Android the first scan waits two minutes: it walks library folders
    // and can fetch metadata per unidentified file, launch-adjacent work the TV
    // shares with its UI. Later scans keep the half-hour cadence.
    {
        let core = core.clone();
        std::thread::spawn(move || {
            if core.link.in_app() && cfg!(target_os = "android") {
                std::thread::sleep(Duration::from_secs(120));
            }
            loop {
                while skips::gaming() { std::thread::sleep(Duration::from_secs(30)); }
                let key = core.tmdb_key();
                core.scan_media();
                // Every half hour, and at once when there's a key to know them by that there wasn't before.
                for _ in 0..360 {
                    std::thread::sleep(Duration::from_secs(5));
                    if core.tmdb_key() != key { break; }
                }
            }
        });
    }
    // Core's status as an account record ("cst", under core's id), for the control panel: it reads it even when core
    // is off or out of reach (showing when it was last seen). Written when something changed (at most every 2 minutes)
    // and at least every 15 minutes.
    if !cfg!(target_os = "android") {
        let core = core.clone();
        std::thread::spawn(move || {
            let (mut last, mut written) = (
                Value::Null,
                std::time::Instant::now() - Duration::from_secs(3600),
            );
            loop {
                if !core.link.serves() {
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }
                let mut status = core.health(true);
                if let Some(o) = status.as_object_mut() {
                    o.remove("account");
                    o.remove("core");
                }
                status["indexers"] = Value::Array(core.services.prowlarr_indexers());
                let since = written.elapsed();
                let forced = core
                    .status_now
                    .swap(false, std::sync::atomic::Ordering::SeqCst);
                if (status != last && (forced || since >= Duration::from_secs(120)))
                    || since >= Duration::from_secs(900)
                {
                    let mut out = status.clone();
                    out["at"] = json!(std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0));
                    match core.link.put_own("cst", out) {
                        Ok(()) => {
                            last = status;
                            written = std::time::Instant::now();
                        }
                        Err(e) if e != "not signed in" => {
                            eprintln!("jasktv-core: couldn't publish status: {e}")
                        }
                        Err(_) => {}
                    }
                }
                // A minute between looks, or sooner when a command asks for fresh status.
                for _ in 0..30 {
                    if core.status_now.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        });
    }
    // What a phone or a Windows PC tells of with the app closed.
    if notices::wanted() {
        let core = core.clone();
        std::thread::spawn(move || api::coming::run(core));
    }
    // Commands from the control panel arrive as records; the live connection wakes core when any record changes.
    {
        let core = core.clone();
        std::thread::spawn(move || {
            let cleanup = crate::rooms::net::cleanup_path();
            live(core, &cleanup, None);
        });
    }
    // Keep blocking artwork and media bodies away from control requests.
    let workers = [
        (4, "control"),
        (4, "catalogue"),
        (8, "images"),
        (4, "media"),
    ]
    .map(|(count, name)| {
        let (tx, rx) = std::sync::mpsc::channel::<(Request, std::time::Instant, bool)>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        let timing = std::env::var_os("JASKTV_REQUEST_LOG").is_some();
        for _ in 0..count {
            let (rx, core) = (rx.clone(), core.clone());
            std::thread::Builder::new()
                .name(format!("core-{name}"))
                .spawn(move || loop {
                    let request = { rx.lock().unwrap().recv() };
                    let Ok((request, queued, shared)) = request else {
                        break;
                    };
                    let started = std::time::Instant::now();
                    let what = (name == "control").then(|| plain_path(request.url()));
                    core.handle(request, shared);
                    // Nothing in this lane may take long: who has the stream is answered in it.
                    if let Some(what) = what.filter(|_| queued.elapsed() > Duration::from_secs(2)) {
                        eprintln!("core: {what} waited {} ms and took {} ms", started.duration_since(queued).as_millis(), started.elapsed().as_millis());
                    }
                    if timing {
                        eprintln!(
                            "core request {name}: queued {} ms, handled {} ms",
                            started.duration_since(queued).as_millis(),
                            started.elapsed().as_millis()
                        );
                    }
                })
                .expect("core request worker");
        }
        tx
    });
    let give = move |request: Request, shared: bool| {
        let class = request_class(request.url());
        if let Err(e) = workers[class].send((request, std::time::Instant::now(), shared)) {
            let _ = e.0 .0.respond(Response::empty(503));
        }
    };
    if embedded && !cfg!(target_os = "android") {
        let (link, give) = (core.link.clone(), give.clone());
        std::thread::spawn(move || share::run(link, on_network, move |request| give(request, true)));
    }
    let listener = std::thread::spawn(move || {
        while let Ok(request) = server.recv() {
            give(request, false);
        }
    });
    if embedded {
        return;
    }
    let _ = listener.join();
}

/// The first three parts of what is asked for, for the log: no secret, no question and no key.
fn plain_path(url: &str) -> String {
    let path = url.split('?').next().unwrap_or("");
    let path = path.strip_prefix("/s/").and_then(|p| p.split_once('/').map(|(_, rest)| rest)).unwrap_or(path.trim_start_matches('/'));
    path.split('/').take(3).map(|p| if p.len() > 12 { "…" } else { p }).collect::<Vec<_>>().join("/")
}

/// Routing hints only: authentication remains in Core::handle.
fn request_class(url: &str) -> usize {
    let path = decode(url.split('?').next().unwrap_or(""));
    let path = path
        .strip_prefix("/s/")
        .and_then(|p| p.split_once('/').map(|(_, rest)| rest))
        .unwrap_or(path.trim_start_matches('/'));
    let parts: Vec<_> = path.split('/').collect();
    match parts.as_slice() {
        ["img", ..] => 2,
        ["api", "direct" | "stream"] | ["media", _, _] | ["pass", _, _] | ["torrent", _] => 3,
        ["library", _, name] if *name != "remove" => 3,
        // These wait: for another device, for the provider's count, for the catalogue.
        ["api", "logins", "stop" | "claim"] | ["api", "devices", "resolve"] => 1,
        ["api", "position" | "devices" | "logins" | "watchlist", ..] | ["api", "skips"] | ["health"] => 0,
        _ => 1,
    }
}

type Reply = Response<std::io::Cursor<Vec<u8>>>;

/// Whether part of the request's body may still be on its way (tiny_http has read those of up to 1024 bytes).
fn unread_body(request: &Request) -> bool {
    request.body_length().is_some_and(|n| n > 1024)
        || request.headers().iter().any(|h| h.field.equiv("Transfer-Encoding") || h.field.equiv("Expect"))
}

impl Core {
    /// `shared`: it came over the home network to an app that is a server too (share.rs).
    fn handle(&self, mut request: Request, shared: bool) {
        let (raw_path, query) = match request.url().split_once('?') {
            Some((p, q)) => (decode(p), parse_query(q)),
            None => (decode(request.url()), HashMap::new()),
        };
        // What plays elsewhere from here, and not the questions that wait for news.
        let _serving = (shared && request_class(request.url()) == 3).then(|| share::Serving::new(request.remote_addr().map(|a| a.ip().to_canonical())));
        let host = request
            .headers()
            .iter()
            .find(|h| h.field.equiv("Host"))
            .map(|h| h.value.as_str().to_string())
            .unwrap_or_else(|| "localhost:7000".into());
        // The secret as a path prefix (for players and Stremio) or a Bearer header (for zedTV).
        // Paired clients (see Link::pair_exchange) authenticate the same two ways with their own token.
        let field = |name: &'static str| {
            request
                .headers()
                .iter()
                .find(|h| h.field.equiv(name))
                .map(|h| h.value.as_str())
        };
        let framed = raw_path
            .strip_prefix("/s/")
            .and_then(|r| r.split('/').next());
        let bearer = field("Authorization").and_then(|v| v.strip_prefix("Bearer "));
        let presented = framed.or(bearer).filter(|p| self.link.token_ok(p));
        let from = access::From {
            host: &host,
            cookie: field("Cookie"),
            origin: field("Origin"),
            fetch_site: field("Sec-Fetch-Site"),
        };
        let authorised = presented.is_some()
            || (from.cookie.is_some() && access::browser(&from, &self.link.browser_cookie()));
        let path = match framed {
            Some(seg) if presented.is_some() => raw_path[3 + seg.len()..].to_string(),
            _ => raw_path.clone(),
        };
        // What an address given back to this asker starts with, so it can use it: its own token, never another's.
        let prefix = presented.map(|p| format!("/s/{p}")).unwrap_or_default();
        let base = format!("http://{host}{prefix}");
        if !authorised && !access::known_host(&host, &self.hosts) {
            let _ = request.respond(
                Response::from_string("jasktv-core: this server isn't known by that name. Use its IP address, or add the name to \"advertise\" in core's config.")
                    .with_status_code(403),
            );
            return;
        }
        if shared && share::refused(&path) {
            let _ = request.respond(Response::empty(404));
            return;
        }
        // To the other devices, an app that serves them is a server.
        let in_app = self.link.in_app() && !shared;
        if shared && path.starts_with("/xtream/") && query.contains_key("since") {
            self.provider.follow_for_others();
        }
        // A request with a body still to come keeps whoever answers it until it has all arrived, and anyone can say one is
        // coming and send nothing. The small ones have been read already; without the secret there's no other kind.
        if !authorised && unread_body(&request) {
            std::thread::spawn(move || request.respond(Response::from_string("too large").with_status_code(413)));
            return;
        }
        // A device let in by a code shown on this server may use it, but isn't the account's: with its token it could
        // otherwise put itself on the account.
        let mut first = path.trim_start_matches('/').split('/');
        if matches!((first.next(), first.next(), first.next()), (Some("account" | "admin"), ..) | (Some("api"), Some("manage" | "receive"), _) | (Some("api"), Some("downloads"), Some("set")))
            && presented.is_some_and(|p| self.link.paired_client_ok(p))
        {
            let _ = request.respond(
                json_response(json!({ "error": "A device paired with a code can't change the server or its account." })).with_status_code(403),
            );
            return;
        }
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let response = match (parts.as_slice(), authorised) {
            // A server's address is its dashboard (with the secret, or a browser that opened it from the tray or
            // `jasktv-core dashboard`); otherwise, sign-in and status. An app has no pages: all of it is in its Settings
            // (api/manage.rs).
            ([""], true) if !in_app => html(self.shell(
                "overview",
                query.get("note").map(String::as_str).unwrap_or(""),
                &self.overview_page(),
            )),
            ([""], _) if !in_app => html(self.setup_page(false)),
            (["open"], _) if !in_app && query.get("t").is_some_and(|t| self.tickets.take(t)) => {
                Response::from_string("")
                    .with_status_code(303)
                    .with_header(header("Location", "/"))
                    .with_header(header("Set-Cookie", &access::set_cookie(&self.link.browser_cookie())))
                    .with_header(header("Cache-Control", "no-store"))
            }
            (["health"], _) => {
                // The app's sign-in page is open: it shows this device's code.
                if authorised && query.contains_key("pair") {
                    self.link.want_code();
                }
                // An app's own core has no services to report, and its app asks often.
                let mut h = self.health(authorised && !in_app);
                if authorised && !in_app {
                    if let Some(media) = &self.media {
                        h["library"] = media.library_counts();
                    }
                }
                // An app running core inside it shows the phone sign-in itself:
                // the code to type, what the phone should show, and the QR code as rows of modules ('1' dark).
                if authorised {
                    if let Status::Pairing {
                        code,
                        link,
                        fingerprint,
                    } = self.link.status()
                    {
                        let rows: Vec<String> =
                            qrcode::QrCode::new(link.as_bytes())
                                .map(|q| {
                                    let w = q.width();
                                    q.to_colors()
                                        .chunks(w)
                                        .map(|r| {
                                            r.iter()
                                                .map(|c| {
                                                    if *c == qrcode::Color::Dark {
                                                        '1'
                                                    } else {
                                                        '0'
                                                    }
                                                })
                                                .collect()
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                        h["pairing"] = json!({ "code": code, "link": link, "fingerprint": fingerprint, "qr": rows });
                    }
                }
                json_response(h)
            }
            // Local pairing (no account): a client that can read the code this server is showing
            // exchanges it for its own token + the mesh key. Unauthenticated by design — the code
            // is the proof, and it only ever exists where the operator can see it.
            (["pair"], _) if !in_app && *request.method() == tiny_http::Method::Post => {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(
                    &mut std::io::Read::take(request.as_reader(), 64 * 1024),
                    &mut body,
                );
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let code = v["code"].as_str().unwrap_or("");
                let name = v["name"].as_str().unwrap_or("Device");
                let kind = v["kind"].as_str().unwrap_or("device");
                match self.link.pair_exchange(code, name, kind) {
                    Some((token, mesh_key)) => json_response(
                        json!({ "token": token, "meshKey": mesh_key, "name": crate::link::device_name(), "deviceId": self.link.mesh_identity().map(|(id, _)| id).unwrap_or_default() }),
                    ),
                    None => Response::from_string("bad code").with_status_code(401),
                }
            }
            // A discovered client asks this server to show a pairing code: the code is minted here
            // and only ever shown where the operator can see it (panel/log below), never returned.
            (["pair-begin"], _) if !in_app && *request.method() == tiny_http::Method::Post => {
                // Anyone on the network can ask, so a code already showing stays: a neighbour can't replace it.
                let expires_at = match self.link.pairing_current() {
                    Some((_, expires_at)) => expires_at,
                    None => {
                        let (code, expires_at) = self.link.pair_begin();
                        eprintln!("jasktv-core: pairing code {code} requested by a device on the network (expires in 5 minutes)");
                        expires_at
                    }
                };
                json_response(json!({ "expiresAt": expires_at }))
            }
            (["api", "matching"], true) => json_response(self.matcher.status()),
            // Signing core in to the account from an app (the desktop client's sign-in screen): {email, password}.
            (["account", "login"], _)
                if authorised && *request.method() == tiny_http::Method::Post =>
            {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(
                    &mut std::io::Read::take(request.as_reader(), 16 * 1024),
                    &mut body,
                );
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let (email, password) = (
                    v["email"].as_str().unwrap_or("").trim(),
                    v["password"].as_str().unwrap_or(""),
                );
                if email.is_empty() || password.is_empty() {
                    json_response(json!({ "error": "Enter your email and password" }))
                } else {
                    match self.link.login(email, password) {
                        Ok(_) => {
                            self.status_now
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                            json_response(json!({ "ok": true }))
                        }
                        Err(e) => json_response(json!({ "error": e })),
                    }
                }
            }
            // Signing core out from an app: local records stay (see Link::logout), only the account goes.
            (["account", "logout"], _)
                if authorised && *request.method() == tiny_http::Method::Post =>
            {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 1024), &mut body);
                let keep = serde_json::from_str::<Value>(&body).is_ok_and(|v| v["keep"] == true);
                match self.link.logout_keeping(keep) {
                    Ok(()) => {
                        self.status_now
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        json_response(json!({ "ok": true }))
                    }
                    Err(e) => json_response(json!({ "error": e })),
                }
            }
            (
                ["account", action @ ("invite-start" | "invite-info" | "invite-cancel" | "invite-claim")],
                _,
            ) if authorised && *request.method() == tiny_http::Method::Post => {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(
                    &mut std::io::Read::take(request.as_reader(), 16 * 1024),
                    &mut body,
                );
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let code = v["code"].as_str().unwrap_or("");
                let result = if *action != "invite-start"
                    && (code.len() != 8
                        || !code
                            .bytes()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()))
                {
                    Err("Enter an eight-character invitation code.".into())
                } else {
                    match *action {
                        "invite-start" => self.link.invite_start(),
                        "invite-info" => self.link.invite_info(code),
                        "invite-cancel" => self.link.invite_cancel(code),
                        _ => self.link.invite_claim(code),
                    }
                };
                match result {
                    Ok(mut v) => {
                        if let Some(link) = v["link"].as_str() {
                            let rows: Vec<String> = qrcode::QrCode::new(link.as_bytes())
                                .map(|q| {
                                    let w = q.width();
                                    q.to_colors()
                                        .chunks(w)
                                        .map(|r| {
                                            r.iter()
                                                .map(|c| {
                                                    if *c == qrcode::Color::Dark {
                                                        '1'
                                                    } else {
                                                        '0'
                                                    }
                                                })
                                                .collect()
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            v["qr"] = json!(rows);
                        }
                        json_response(v)
                    }
                    Err(e) => json_response(json!({"error":e})),
                }
            }
            // How this account server signs people in.
            (["account", "methods"], _)
                if authorised && *request.method() == tiny_http::Method::Get =>
            {
                self.link.want_code();
                json_response(self.link.sign_in_methods().unwrap_or_else(|e| json!({ "error": e })))
            }
            // Who the account is and the devices signed in to it, for the app's Settings.
            (["account", "devices"], _)
                if authorised && *request.method() == tiny_http::Method::Get =>
            {
                json_response(
                    self.link
                        .account_devices()
                        .map(|account| self.lan.describe_account(account))
                        .unwrap_or_else(|e| json!({ "error": e })),
                )
            }
            // The address that leads any screen in this home to this computer's page.
            (["account", "screen"], _)
                if authorised && *request.method() == tiny_http::Method::Get =>
            {
                json_response(self.link.screen_link().unwrap_or_else(|e| json!({ "error": e })))
            }
            // Signing one of them out: {id}.
            (["account", "device-remove"], _)
                if authorised && *request.method() == tiny_http::Method::Post =>
            {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(
                    &mut std::io::Read::take(request.as_reader(), 16 * 1024),
                    &mut body,
                );
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                json_response(
                    self.link
                        .remove_account_device(v["id"].as_str().unwrap_or(""))
                        .unwrap_or_else(|e| json!({ "error": e })),
                )
            }
            // Approving another device's sign-in code from a signed-in app (the phone approver): {code}.
            (["account", "pair-info"], _)
                if authorised && *request.method() == tiny_http::Method::Post =>
            {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(
                    &mut std::io::Read::take(request.as_reader(), 16 * 1024),
                    &mut body,
                );
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let code = v["code"].as_str().unwrap_or("");
                match self.link.pair_approve_info(code, v["key"].as_str().unwrap_or("")) {
                    Ok(info) => json_response(info),
                    Err(e) => json_response(json!({ "error": e })),
                }
            }
            (["account", "pair-approve"], _)
                if authorised && *request.method() == tiny_http::Method::Post =>
            {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(
                    &mut std::io::Read::take(request.as_reader(), 16 * 1024),
                    &mut body,
                );
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let code = v["code"].as_str().unwrap_or("");
                match self
                    .link
                    .pair_approve(code, v["fingerprint"].as_str().unwrap_or(""), v["key"].as_str().unwrap_or(""))
                {
                    Ok(name) => json_response(json!({ "ok": true, "name": name })),
                    Err(e) => json_response(json!({ "error": e })),
                }
            }
            // Who is signing in to the account now; and the number someone here picked for one of them.
            (["account", "asks"], _) if authorised && *request.method() == tiny_http::Method::Get => json_response(json!(self.link.asks())),
            (["account", "asks"], _) if authorised && *request.method() == tiny_http::Method::Post => {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 4096), &mut body);
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                json_response(self.link.answer_ask(v["code"].as_str().unwrap_or(""), v["number"].as_str().unwrap_or("")).unwrap_or_else(|e| json!({ "error": e })))
            }
            (["admin", rest @ ..], true) if !in_app => {
                let rest: Vec<&str> = rest.to_vec();
                if *request.method() == tiny_http::Method::Post {
                    let mut body = String::new();
                    let _ = std::io::Read::read_to_string(
                        &mut std::io::Read::take(request.as_reader(), 64 * 1024),
                        &mut body,
                    );
                    let form: HashMap<String, String> = parse_query(&body);
                    if rest.as_slice() == ["pair-code"]
                        && request.headers().iter().any(|h| {
                            h.field.equiv("Accept") && h.value.as_str().contains("application/json")
                        })
                    {
                        let (code, expires_at) = self.link.pair_begin();
                        json_response(json!({ "code": code, "expiresAt": expires_at }))
                    } else if rest.as_slice() == ["open-link"] {
                        // A one-time address that opens this dashboard in a browser on any device that can reach it.
                        json_response(json!({ "path": format!("/open?t={}", self.tickets.issue()) }))
                    } else {
                        let note = if rest.as_slice() == ["update"] {
                            // Answer first, then restart: the page reloads itself once the new build is up.
                            match update::staged_version() {
                                Some(v) => {
                                    let services = self.services.clone();
                                    std::thread::spawn(move || {
                                        std::thread::sleep(Duration::from_millis(800));
                                        let e = update::apply(|| services.stop_all());
                                        eprintln!("update: {e}");
                                    });
                                    format!(
                                        "Updating to {v}; the server is back in about 10 seconds"
                                    )
                                }
                                None => "No working update is staged".into(),
                            }
                        } else {
                            self.admin_action(&rest, &form).unwrap_or_else(|e| e)
                        };
                        let page = form
                            .get("back")
                            .map(String::as_str)
                            .filter(|b| ["library", "downloads", "services", "devices"].contains(b))
                            .map(|b| format!("/{b}"))
                            .unwrap_or_default();
                        let back = format!(
                            "{}admin{page}?note={}",
                            if framed.is_none() {
                                "/".to_string()
                            } else {
                                format!("{prefix}/")
                            },
                            search::enc(&note)
                        );
                        Response::from_string("")
                            .with_status_code(303)
                            .with_header(header("Location", &back))
                    }
                } else {
                    let note = query.get("note").map(String::as_str).unwrap_or("");
                    match (rest.as_slice(), &self.media) {
                        (["library.json"], Some(m)) => {
                            let _ = request.respond(json_response(json!({ "files": m.list_full(), "folders": m.folders(), "status": m.status() })));
                            return;
                        }
                        (["search"], _) => {
                            // TMDB candidates for identifying a title by hand: id, title, year, poster.
                            let kind = if query.get("kind").map(String::as_str) == Some("tv") {
                                "tv"
                            } else {
                                "movie"
                            };
                            let q = format!(
                                "query={}",
                                search::enc(query.get("q").map(String::as_str).unwrap_or(""))
                            );
                            let found: Value = self
                                .meta
                                .tmdb(&format!("search/{kind}"), &q, &self.tmdb_key())
                                .and_then(|b| serde_json::from_slice(&b).ok())
                                .unwrap_or_default();
                            let list: Vec<Value> = found["results"].as_array().cloned().unwrap_or_default().iter().take(18).map(|v| json!({
                                "id": v["id"], "title": v["title"].as_str().or(v["name"].as_str()),
                                "year": v["release_date"].as_str().or(v["first_air_date"].as_str()).and_then(|d| d.get(..4)),
                                "poster": v["poster_path"].as_str().map(|p| format!("https://image.tmdb.org/t/p/w185{p}")) })).collect();
                            let _ = request.respond(json_response(Value::Array(list)));
                            return;
                        }
                        _ => {}
                    }
                    html(match rest.as_slice() {
                        ["library"] => self.shell("library", note, &self.admin_page()),
                        ["downloads"] => self.shell("downloads", note, &self.downloads_page()),
                        ["services"] => self.shell("services", note, &self.services_page()),
                        ["devices"] => self.shell("devices", note, &self.devices_page()),
                        _ => self.shell("overview", note, &self.overview_page()),
                    })
                }
            }
            // The client API (api.rs).
            // A recording file, finished or still growing: byte ranges and a reader that waits at the end.
            (["api", "recordings", "file", id], true) => {
                crate::recordings_routes::file(self, request, id, &query);
                return;
            }
            (["api", "stream"], true) => {
                let start: f64 = query.get("t").and_then(|t| t.parse().ok()).unwrap_or(0.0);
                self.api.stream(
                    self,
                    request,
                    query.get("k").map(String::as_str).unwrap_or(""),
                    start,
                );
                return;
            }
            (["api", "direct"], true) => {
                self.api.direct(
                    self,
                    request,
                    query.get("k").map(String::as_str).unwrap_or(""),
                    query.get("resolve").map(String::as_str) == Some("1"),
                    &prefix,
                    query.get("ask").map(String::as_str) == Some("1"),
                );
                return;
            }
            // Answered from its own thread: it may wait for the playlist's one stream.
            (["api", "probe"], true) => {
                self.api.probe_reply(request, &query);
                return;
            }
            // A tap segment's 32 kHz PCM (gzipped s16le): too large for the generic API body's limit.
            (["api", "skips", "pcm"], true) => {
                let mut body = Vec::new();
                let mut limited = std::io::Read::take(request.as_reader(), 64 << 20);
                let _ = std::io::Read::read_to_end(&mut limited, &mut body);
                let (code, v) = self.api.ingest_pcm(self, &query, &body);
                let _ = request.respond(json_response(v).with_status_code(code));
                return;
            }
            // Another of the account's devices sends a copy here (library/receive.rs): in parts too large for the rest of the API.
            (["api", "receive", rest @ ..], true) if *request.method() == tiny_http::Method::Post => {
                static RECEIVING: library::Room = library::Room::new(6);
                let Some(l) = self.library.clone().filter(|_| self.link.serves()) else {
                    let _ = request.respond(json_response(json!({ "error": "This isn’t a media server." })).with_status_code(400));
                    return;
                };
                let (rest, query): (Vec<String>, _) = (rest.iter().map(|r| r.to_string()).collect(), query.clone());
                library::in_room(&RECEIVING, request, move |mut request| {
                    let mut body = Vec::new();
                    let read = std::io::Read::read_to_end(&mut std::io::Read::take(request.as_reader(), library::RECEIVE_MOST), &mut body);
                    // A part that broke off is less than was meant: the next begins where this one would have.
                    let (code, v) = if read.is_err() { (400, json!({ "error": "It broke off." })) } else {
                        l.receive(&rest.iter().map(String::as_str).collect::<Vec<_>>(), &query, &body)
                    };
                    let _ = request.respond(json_response(v).with_status_code(code));
                });
                return;
            }
            (["api", rest @ ..], true) => {
                // Embedded device controls are for the native client only. A website must not
                // be able to read presence or send commands through the loopback API.
                if in_app
                    && matches!(rest.first(), Some(&"devices" | &"logins" | &"multiview" | &"faults" | &"manage" | &"downloads" | &"subtitles" | &"recordings" | &"room"))
                    && (!request.remote_addr().is_some_and(|a| a.ip().is_loopback())
                        || !host.starts_with("127.0.0.1:")
                        || request
                            .headers()
                            .iter()
                            .any(|h| h.field.equiv("Origin") || h.field.equiv("Sec-Fetch-Site")))
                {
                    let _ = request
                        .respond(Response::from_string("native client only").with_status_code(403));
                    return;
                }
                let cors = |r: Reply| {
                    r.with_header(header("Access-Control-Allow-Origin", "*"))
                        .with_header(header("Access-Control-Allow-Headers", "*"))
                        .with_header(header("Access-Control-Allow-Methods", "GET, POST, OPTIONS"))
                };
                if *request.method() == tiny_http::Method::Options {
                    let _ = request.respond(cors(Response::from_string("").with_status_code(204)));
                    return;
                }
                // An import file may be up to 64 MiB: read on its own before the API's small body limit.
                if *request.method() == tiny_http::Method::Post
                    && rest.len() == 2 && rest[0] == "import" && rest[1] == "file"
                {
                    self.api.import_upload(request, query);
                    return;
                }
                let mut body = Vec::new();
                if *request.method() == tiny_http::Method::Post {
                    let _ = std::io::Read::read_to_end(
                        &mut std::io::Read::take(request.as_reader(), 256 * 1024),
                        &mut body,
                    );
                }
                let rest: Vec<&str> = rest.to_vec();
                let subtitles = match &rest[..] {
                    ["subtitles"] => Some(""),
                    ["subtitles", first, ..] if *first != "addons" => Some(*first),
                    _ => None,
                };
                if let Some(what) = subtitles {
                    self.api.subtitles_reply(request, what, query, body);
                    return;
                }
                // Watch together belongs to the native app alone; a read answers off without starting anything.
                if rest.first() == Some(&"room") {
                    if !in_app {
                        let _ = request.respond(cors(Response::from_string("no such API").with_status_code(404)));
                        return;
                    }
                    if rest[1..] == ["media"] && body.is_empty() {
                        crate::rooms::net::serve_guest_media(self, request, &prefix);
                        return;
                    }
                    let (code, v) = crate::rooms::net::handle(self, &rest[1..], &query, (!body.is_empty()).then_some(&body[..]));
                    let _ = request.respond(cors(json_response(v).with_status_code(code)));
                    return;
                }
                if body.is_empty() && matches!(rest[..], ["live"]) {
                    cors(json_text(self.api.live_window(self, &query)))
                } else {
                    match self
                        .api
                        .handle_method(self, request.method(), &rest, &query, (!body.is_empty()).then_some(&body[..]))
                    {
                        Some((code, v)) => cors(json_response(v).with_status_code(code)),
                        None => cors(Response::from_string("no such API").with_status_code(404)),
                    }
                }
            }
            // The web client: static files from web/ beside the server (index.html, the app's wasm and scripts).
            (["web", rest @ ..], true) => {
                let root = base_dir().join("web");
                let file = access::file_under(&root, rest).unwrap_or_default();
                match std::fs::File::open(&file) {
                    Ok(f) => {
                        let kind = match file.extension().and_then(|e| e.to_str()).unwrap_or("") {
                            "html" => "text/html; charset=utf-8",
                            "js" | "mjs" => "text/javascript",
                            "wasm" => "application/wasm",
                            "css" => "text/css",
                            "json" => "application/json",
                            "png" => "image/png",
                            "svg" => "image/svg+xml",
                            "ttf" => "font/ttf",
                            "woff2" => "font/woff2",
                            _ => "application/octet-stream",
                        };
                        // The loader names app.js and app_bg.wasm with ?v=<content hash>, and snippets/ folders are named by
                        // their content: those never change under one URL, so the browser keeps them (and the compiled wasm).
                        let fixed = query.contains_key("v") || rest.first() == Some(&"snippets");
                        let cache = if fixed {
                            "public, max-age=31536000, immutable"
                        } else {
                            "no-cache"
                        };
                        let _ = request.respond(
                            Response::from_file(f)
                                .with_header(header("Content-Type", kind))
                                .with_header(header("Cache-Control", cache)),
                        );
                        return;
                    }
                    Err(_) => Response::from_string("not found").with_status_code(404),
                }
            }
            (["media"], true) => match &self.media {
                Some(m) => {
                    use sha2::Digest;
                    let list = m.list().to_string().into_bytes();
                    let tag = format!("{:x}", sha2::Sha256::digest(&list));
                    let headers = vec![header("Content-Type", "application/json; charset=utf-8")];
                    let _ = respond_list(request, &list[..], Some(list.len()), Some(&tag), headers);
                    return;
                }
                None => Response::from_string("no media").with_status_code(404),
            },
            // A provider's stream that this server has for all of them. A channel's pieces take as long as they take.
            (["pass", id, name], true) => {
                let (id, name) = (id.to_string(), name.to_string());
                library::on_its_own(request, move |request| pass::serve(request, &id, &name));
                return;
            }
            (["media", id, _name], true) => {
                match self.media.as_ref().and_then(|m| m.file(id)) {
                    Some(file) => {
                        recordings_routes::serve_media(self, request, &file);
                        return;
                    }
                    None => Response::from_string("not found").with_status_code(404),
                }
            }
            // Everything below needs the secret too.
            (_, false) => {
                Response::from_string(
                    "jasktv-core: this needs core's access secret (see the setup page)",
                )
                .with_status_code(401)
            }
            // A playlist's cached list (films, series, their categories), byte for byte as the provider sent it.
            // What was removed from a list since ?since= (ids), for a device applying changes.
            (["xtream", source, action, "removed"], true) => {
                let since: i64 = query.get("since").and_then(|s| s.parse().ok()).unwrap_or(0);
                match self
                    .provider
                    .deltas
                    .as_ref()
                    .and_then(|d| d.since(source, action, since))
                    .filter(|_| self.provider.file(source, action).is_some())
                {
                    Some((_, removed, _)) => {
                        json_response(serde_json::from_str(&removed).unwrap_or(Value::Null))
                    }
                    None => Response::from_string("no changes kept").with_status_code(404),
                }
            }
            // Only the entries that changed since ?since=, when core has tracked the list since then.
            (["xtream", source, action], true)
                if query.get("since").is_some_and(|s| s != "0")
                    && self.provider.file(source, action).is_some()
                    && self
                        .provider
                        .deltas
                        .as_ref()
                        .and_then(|d| d.since(source, action, query["since"].parse().unwrap_or(0)))
                        .is_some() =>
            {
                let (changed, _, now) = self
                    .provider
                    .deltas
                    .as_ref()
                    .unwrap()
                    .since(source, action, query["since"].parse().unwrap_or(0))
                    .unwrap();
                eprintln!(
                    "served {action} changes to {}",
                    request
                        .remote_addr()
                        .map(|a| a.ip().to_string())
                        .unwrap_or_default()
                );
                let _ = request.respond(
                    Response::from_string(changed)
                        .with_header(header("Content-Type", "application/json; charset=utf-8"))
                        .with_header(header("X-Core-Delta", "1"))
                        .with_header(header("X-Core-Now", &now.to_string()))
                        .with_header(header("Access-Control-Allow-Origin", "*")),
                );
                return;
            }
            (["xtream", source, action], true) => match self
                .provider
                .file(source, action)
                .and_then(|p| std::fs::File::open(p).ok())
            {
                Some(file) => {
                    eprintln!(
                        "served {action} to {}",
                        request
                            .remote_addr()
                            .map(|a| a.ip().to_string())
                            .unwrap_or_default()
                    );
                    let kind = if *action == provider::GUIDE {
                        "application/xml"
                    } else {
                        "application/json; charset=utf-8"
                    };
                    // The whole list: the time to ask for changes from next.
                    let now = self
                        .provider
                        .deltas
                        .as_ref()
                        .and_then(|d| d.indexed(source, action))
                        .map(|t| header("X-Core-Now", &t.to_string()));
                    let stamp = self.provider.content_stamp(source, action);
                    let len = file.metadata().ok().map(|m| m.len() as usize);
                    let headers = [Some(header("Content-Type", kind)), now].into_iter().flatten().collect();
                    let _ = respond_list(request, file, len, stamp.as_ref().map(|s| s.1.as_str()), headers);
                    return;
                }
                None => Response::from_string("not cached").with_status_code(404),
            },
            // The network's guide for a playlist (see guides.rs): gzip XMLTV.
            (["guide", source], true) => match self
                .guides
                .file(source)
                .and_then(|p| std::fs::File::open(p).ok())
            {
                Some(f) => {
                    let _ = request.respond(
                        Response::from_file(f)
                            .with_header(header("Content-Type", "application/gzip")),
                    );
                    return;
                }
                None => json_response(json!({ "error": "no guide for this playlist yet" }))
                    .with_status_code(404),
            },
            // TMDB matches for a playlist and every TMDB title, as the app's bulk chunks (one JSON object a line).
            (["catalogue", source, "tmdb"], true) if source.len() == 64 => {
                let since: i64 = query.get("since").and_then(|s| s.parse().ok()).unwrap_or(0);
                let path = base_dir().join("cache").join(format!(
                    "tmdb-{source}-{}.ndjson",
                    std::process::id() as u64 * 1000 + rand_suffix()
                ));
                let mut out = std::io::BufWriter::new(match std::fs::File::create(&path) {
                    Ok(f) => f,
                    Err(e) => {
                        eprintln!("export: {e}");
                        return;
                    }
                });
                self.matcher.export(source, since, |chunk| {
                    serde_json::to_writer(&mut out, chunk).is_ok()
                        && std::io::Write::write_all(&mut out, b"\n").is_ok()
                });
                drop(out);
                eprintln!(
                    "served TMDB matches to {}",
                    request
                        .remote_addr()
                        .map(|a| a.ip().to_string())
                        .unwrap_or_default()
                );
                let file = std::fs::File::open(&path);
                // The open handle keeps the data readable; the name can go now (Windows: after the reply).
                #[cfg(unix)]
                let _ = std::fs::remove_file(&path);
                match file {
                    Ok(f) => {
                        let _ = request.respond(
                            Response::from_file(f)
                                .with_header(header("Content-Type", "application/x-ndjson")),
                        );
                    }
                    Err(_) => {
                        let _ = request
                            .respond(Response::from_string("export failed").with_status_code(500));
                    }
                }
                #[cfg(not(unix))]
                let _ = std::fs::remove_file(&path);
                return;
            }
            // Title details (TMDB) and review scores (OMDb), fetched once with the account's keys and kept for every device.
            (["meta", "tmdb", ..], true) => {
                let raw = request
                    .url()
                    .split_once('?')
                    .map(|(_, q)| q.to_string())
                    .unwrap_or_default();
                let key = self.link.synced(|s| {
                    s.settings
                        .get("tmdbKey")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string()
                });
                match self.meta.tmdb(
                    path.trim_start_matches('/')
                        .trim_start_matches("meta/tmdb/"),
                    &raw,
                    &key,
                ) {
                    Some(body) => Response::from_data(body)
                        .with_header(header("Content-Type", "application/json")),
                    None => Response::from_string("not available").with_status_code(404),
                }
            }
            (["meta", "omdb"], true) => {
                let key = self.link.synced(|s| {
                    s.settings
                        .get("omdbKey")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string()
                });
                match query.get("i").and_then(|i| self.meta.omdb(i, &key)) {
                    Some(body) => Response::from_data(body)
                        .with_header(header("Content-Type", "application/json")),
                    None => Response::from_string("not available").with_status_code(404),
                }
            }
            // A TMDB poster or backdrop, from core's cache (for every device).
            (["img", "jellyfin", id, kind], true) => {
                self.api.jellyfin_image(self, request, id, kind);
                return;
            }
            (["img", "servers", _server, id, kind], true) => {
                self.api.server_image(self, request, id, kind);
                return;
            }
            (["img", "drawn", name], true) => match jasktv_engine::live::events::drawn(name) {
                Some(png) => Response::from_data(png).with_header(header("Content-Type", "image/png")).with_header(header("Cache-Control", "max-age=86400")),
                None => Response::from_string("not found").with_status_code(404),
            },
            (["img", ..], true) => {
                // Ahead-of-scroll lookahead marks itself speculative (?prio=speculative, or the
                // legacy ?ahead=1) so disk retention keeps on-screen artwork ahead of it; an
                // unmarked request keeps the historical foreground meaning.
                let speculative = matches!(
                    query
                        .get("prio")
                        .or_else(|| query.get("priority"))
                        .map(String::as_str),
                    Some("speculative" | "spec" | "ahead" | "low" | "background")
                ) || query.get("ahead").map(String::as_str) == Some("1");
                let priority = if speculative {
                    images::Priority::Speculative
                } else {
                    images::Priority::Foreground
                };
                match self.images.get_with_priority(
                    path.trim_start_matches('/').trim_start_matches("img/"),
                    priority,
                ) {
                    Some((file, kind)) => match std::fs::File::open(file) {
                        Ok(f) => {
                            let _ = request.respond(
                                Response::from_file(f)
                                    .with_header(header("Content-Type", kind))
                                    .with_header(header("Cache-Control", "max-age=2592000")),
                            );
                            return;
                        }
                        Err(_) => Response::from_string("not found").with_status_code(404),
                    },
                    None => Response::from_string("not found").with_status_code(404),
                }
            }
            // A torrent's file, from core's own engine or the TorrServer that listens on this machine only.
            (["torrent", name], true) => {
                let Some(request) = self.search.respond_torrent(request, &query) else { return };
                match self.search.torrent_file(name, &query) {
                    Some(url) => torrent::relay(request, url),
                    None => {
                        let _ = request.respond(Response::empty(404));
                    }
                }
                return;
            }
            // A helper doesn't stream: no torrent search, play or Stremio add-on.
            // The tray's actions on this machine (its menu): the same as the control panel's commands.
            (["action", "refresh-lists"], true) => {
                self.provider.refresh_now();
                self.status_now
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                json_response(json!({ "ok": true, "message": "refreshing every list now" }))
            }
            (["action", "restart", name], true) => match services::Kind::from_name(name)
                .ok_or_else(|| "unknown service".to_string())
                .and_then(|k| self.services.restart(k))
            {
                Ok(m) => json_response(json!({ "ok": true, "message": m })),
                Err(e) => json_response(json!({ "ok": false, "message": e })),
            },
            // The home library: what core has stored, copies to fetch, and the files themselves (with seeking).
            (["library"], true) => match &self.library {
                Some(l) if *request.method() == tiny_http::Method::Post => {
                    let mut body = String::new();
                    let _ = std::io::Read::read_to_string(
                        &mut std::io::Read::take(request.as_reader(), 64 * 1024),
                        &mut body,
                    );
                    match serde_json::from_str::<Value>(&body)
                        .map_err(|e| e.to_string())
                        .and_then(|b| l.add(&b))
                    {
                        Ok(id) => json_response(json!({ "ok": true, "id": id })),
                        Err(e) => json_response(json!({ "ok": false, "message": e }))
                            .with_status_code(400),
                    }
                }
                Some(l) => json_response(l.list()),
                None => Response::from_string("this core has no library").with_status_code(404),
            },
            (["library", id, "remove"], true) => match &self.library {
                Some(l) if l.remove(id) => { self.keep_downloads(); json_response(json!({ "ok": true })) }
                _ => Response::from_string("not found").with_status_code(404),
            },
            (["library", id, _name], true) => {
                match self.library.as_ref().and_then(|l| l.file(id)) {
                    Some((file, _)) => {
                        library::serve(request, &file);
                        return;
                    }
                    None => Response::from_string("not found").with_status_code(404),
                }
            }
            // Your own media, for devices: every file with its match, and each file (with seeking).
            (["manifest.json"], true) => json_response(self.search.manifest()),
            (["stream", kind, id], true) => json_response(self.search.streams(kind, id, &base)),
            (["play", _], true) => match self.search.play(&query, &host) {
                Ok(target) => Response::from_string("")
                    .with_status_code(302)
                    .with_header(header("Location", &located(&prefix, &target))),
                Err((code, message)) => {
                    eprintln!("play: {message}");
                    Response::from_string(message).with_status_code(code)
                }
            },
            _ => Response::from_string("not found").with_status_code(404),
        };
        // Any page may read an answer it had the secret for (Stremio's web player); the open ones are for people.
        let _ = request.respond(if authorised {
            response.with_header(header("Access-Control-Allow-Origin", "*"))
        } else {
            response
        });
    }

    /// Whether core is up, signed in, and can reach Prowlarr and TorrServer. Details only with the secret.
    /// `account_message` (only while waiting/standalone, see Status::message) explains why there is
    /// no sign-in code yet, so a TV needn't spin on "getting a code…"; it carries no secrets, so it
    /// is in the minimal reply too (the embedded client asks without the secret).
    fn health(&self, authorised: bool) -> Value {
        let status = self.link.status();
        let account = match &status {
            Status::SignedIn { .. } => "signed_in",
            Status::Pairing { .. } | Status::Waiting(_) => "signing_in",
            Status::Standalone => "standalone",
        };
        let account_message = status.message();
        if !authorised {
            let mut h = json!({ "name": "zedTV Server", "core": true, "version": env!("CARGO_PKG_VERSION"), "account": account });
            if let Some(m) = account_message {
                h["account_message"] = json!(m);
            }
            return h;
        }
        let (prowlarr, torrserver) = self.search.health();
        let (playlists, tmdb_key) = self.link.synced(|s| {
            (
                s.playlists.len(),
                s.settings
                    .get("tmdbKey")
                    .and_then(Value::as_str)
                    .is_some_and(|k| !k.is_empty()),
            )
        });
        let mut h = json!({ "name": "zedTV Server", "core": true, "version": env!("CARGO_PKG_VERSION"), "account": account,
            "synced": { "playlists": playlists, "tmdbKey": tmdb_key }, "provider": self.provider.status(),
            "prowlarr": prowlarr, "torrserver": torrserver, "matching": self.matcher.status(), "shared": self.shared.status(), "services": self.services.status(), "lan_linked": self.lan.linked(), "capabilities": link::capabilities("full"), "role": "full" });
        if let Some(m) = account_message {
            h["account_message"] = json!(m);
        }
        h
    }

    fn tmdb_key(&self) -> String {
        self.link.synced(|s| {
            s.settings
                .get("tmdbKey")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        })
    }

    /// Tells the media library which downloads and recordings there are: they are your files too.
    pub(crate) fn keep_downloads(&self) {
        let Some(m) = &self.media else { return };
        let mut all = self.library.as_ref().map(|l| l.kept()).unwrap_or_default();
        if self.link.synced(|s| s.shared.keys().any(|(c, _)| c == "rec")) {
            all.extend(recordings_routes::kept(self));
        }
        m.keep(all);
    }

    fn scan_media(&self) {
        let Some(m) = &self.media else { return };
        let key = self.tmdb_key();
        m.scan(&|path: &str, q: &str| {
            self.meta
                .tmdb(path, q, &key)
                .and_then(|b| serde_json::from_slice(&b).ok())
        }, &self.anime);
        self.api.warm_library();
    }

    /// A form on the server's page: add or remove a folder, scan, set or clear a match. Returns what to tell you.
    /// Does what its own page, or an app (api/manage.rs), asks. What came of it, or why it couldn't be done.
    fn admin_action(&self, what: &[&str], form: &HashMap<String, String>) -> Result<String, String> {
        let get = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
        match what {
            ["pair-code"] => {
                let (code, _) = self.link.pair_begin();
                return Ok(format!("Pairing code {code} — enter it on the client within 5 minutes"));
            }
            ["devices", "revoke", id] => {
                return if self.link.revoke_paired(id) {
                    Ok("Device revoked. Other paired devices must re-pair (the mesh key rotated).".into())
                } else {
                    Err("No such paired device".into())
                }
            }
            _ => {}
        }
        let Some(m) = &self.media else {
            return Err("This server has no library".into());
        };
        match what {
            ["folder"] => match m.add_folder(get("path"), get("kind")) {
                Ok(()) => {
                    self.spawn_scan();
                    Ok(format!("Added {}; scanning", get("path")))
                }
                Err(e) => Err(e),
            },
            ["folder", "remove"] => {
                m.remove_folder(get("path"));
                Ok(format!("Removed {} (its files are untouched)", get("path")))
            }
            ["scan"] => {
                self.spawn_scan();
                Ok("Scanning".into())
            }
            ["match"] => match get("tmdb")
                .trim()
                .split(['?', '#'])
                .next()
                .unwrap_or("")
                .trim_start_matches("https://www.themoviedb.org/")
                .split(['/', '-'])
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .as_slice()
            {
                // A TMDB id, or a TMDB address ("movie/603-the-matrix", "tv/1396").
                [kind @ ("movie" | "tv"), id, ..] => id
                    .parse()
                    .map_err(|_| "That isn't a TMDB id".to_string())
                    .and_then(|id| {
                        m.set_match(get("id"), kind, id, &|p, q| {
                            self.meta
                                .tmdb(p, q, &self.tmdb_key())
                                .and_then(|b| serde_json::from_slice(&b).ok())
                        })
                    }),
                [id] => id
                    .parse()
                    .map_err(|_| "That isn't a TMDB id".to_string())
                    .and_then(|id| {
                        m.set_match(
                            get("id"),
                            if get("kind") == "episode" {
                                "tv"
                            } else {
                                "movie"
                            },
                            id,
                            &|p, q| {
                                self.meta
                                    .tmdb(p, q, &self.tmdb_key())
                                    .and_then(|b| serde_json::from_slice(&b).ok())
                            },
                        )
                    }),
                _ => Err("Paste a TMDB id or its address".into()),
            },
            ["restart", name] => services::Kind::from_name(name)
                .ok_or_else(|| "unknown service".to_string())
                .and_then(|k| self.services.restart(k)),
            ["trackers"] => self.services.add_starter_trackers(),
            ["refresh-lists"] => {
                self.provider.refresh_now();
                Ok("Refreshing every playlist now".into())
            }
            ["download", "remove"] => match &self.library {
                Some(l) if l.remove(get("id")) => {
                    // It was one of your files too.
                    self.keep_downloads();
                    self.spawn_scan();
                    Ok("Removed".into())
                }
                _ => Err("Not found".into()),
            },
            ["download", "retry"] => match &self.library {
                Some(l) if l.retry(get("id")) => Ok("Trying again".into()),
                _ => Err("Not found".into()),
            },
            ["unmatch"] => {
                m.unmatch(get("id"));
                Ok("Cleared; the next scan matches it again".into())
            }
            _ => Err("Unknown action".into()),
        }
    }

    fn spawn_scan(&self) {
        let (Some(m), key) = (self.media.clone(), self.tmdb_key()) else {
            return;
        };
        let (api, meta, anime) = (self.api.clone(), self.meta.clone(), self.anime.clone());
        std::thread::spawn(move || {
            m.scan(&|p: &str, q: &str| {
                meta.tmdb(p, q, &key)
                    .and_then(|b| serde_json::from_slice(&b).ok())
            }, &anime);
            api.warm_library();
        });
    }

    /// The server's own page for your media: folders (films or shows), scanning, and every title with its TMDB
    /// match; a wrong or missing match is fixed by pasting a TMDB id or address. Opens from this machine without
    /// the secret (the tray's "Open"), from elsewhere only with it.
    /// Your library, like Plex's: a poster grid of films and shows (unidentified ones flagged), each opening its
    /// details with its files and a TMDB search to identify it; folders and scanning above. Drawn in the browser
    /// from admin/library.json.
    fn admin_page(&self) -> String {
        let warn = if self.tmdb_key().is_empty() {
            "<p class=warn>No TMDB key yet: set one in zedTV on any device (Settings → TMDB); it syncs here.</p>"
        } else {
            ""
        };
        format!("{warn}{}", include_str!("library_page.html"))
    }

    /// The server's pages share one frame and the account dashboard's look (same colours, cards, type): a header with
    /// the pages, and a note from the last action.
    fn shell(&self, page: &str, note: &str, body: &str) -> String {
        let nav: String = [
            ("overview", "Overview", ""),
            ("library", "Library", "/library"),
            ("downloads", "Downloads", "/downloads"),
            ("services", "Services", "/services"),
            ("devices", "Devices", "/devices"),
        ]
        .iter()
        .map(|(k, label, href)| {
            format!(
                "<a href=\"admin{href}\"{}>{label}</a>",
                if *k == page { " aria-current=page" } else { "" }
            )
        })
        .collect();
        let mut note = if note.is_empty() {
            String::new()
        } else {
            format!("<div class=notice>{}</div>", escape(note))
        };
        if note.contains("Updating to") {
            note += "<script>setTimeout(()=>location.replace('admin'),10000)</script>";
        }
        let who = match self.link.status() {
            Status::SignedIn { email } => escape(&email),
            _ => String::new(),
        };
        let account = if self.account_panel.is_empty() {
            String::new()
        } else {
            format!(
                "<a class=ghostlink href=\"{}\" target=_blank>Account dashboard ↗</a>",
                escape(&self.account_panel)
            )
        };
        format!("<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><title>zedTV server</title><base href=\"{}\">\
            <style>{}</style><header><h1>zedTV server</h1><nav>{nav}</nav><div class=who>{who}{account}</div></header><main>{note}{body}</main>",
            if page == "overview" { "./" } else { "../" }, STYLE)
    }

    /// Everything this server knows and does, in the account dashboard's cards: the server itself (addresses, the
    /// provider lists it keeps for devices, TMDB matching, Prowlarr and TorrServer, with their actions), the library
    /// it shares, what it keeps for devices, the devices it sees, its caches and the settings it has from devices.
    fn overview_page(&self) -> String {
        let h = self.health(true);
        let e = |t: &str| escape(t);
        let num = |n: i64| {
            let s = n.to_string();
            let mut o = String::new();
            for (i, c) in s.chars().enumerate() {
                if i > 0 && (s.len() - i) % 3 == 0 {
                    o.push(',');
                }
                o.push(c);
            }
            o
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let ago = |at: i64| {
            if at <= 0 {
                return "never".to_string();
            }
            let m = (now - at) / 60_000;
            match m {
                0 => "just now".into(),
                1..=59 => format!("{m} min ago"),
                60..=2879 => format!("{} h ago", m / 60),
                _ => format!("{} d ago", m / 1440),
            }
        };
        let mut out = String::new();
        if matches!(self.link.status(), Status::Pairing { .. }) {
            self.link.want_code();
            let page = self.setup_page(true);
            if let Some(i) = page.find("<h2>") {
                out += &format!("<div class=card style=margin-top:14px>{}</div>", &page[i..]);
            }
        }
        let btn = |action: &str, label: &str| {
            format!("<form method=post action=admin/{action}><button class=ghost>{label}</button></form>")
        };

        // This server.
        let names = self.provider.names();
        let list_name = |a: &str| match a {
            "get_vod_streams" => Some("Movies"),
            "get_series" => Some("TV shows"),
            "get_live_streams" => Some("Live channels"),
            "xmltv" => Some("Guide"),
            _ => None,
        };
        let mut lists = String::new();
        if let Some(o) = h["provider"].as_object() {
            for (k, v) in o {
                let Some((src, action)) = k.split_once('/') else {
                    continue;
                };
                let Some(label) = list_name(action) else {
                    continue;
                };
                let size = if action == "xmltv" {
                    format!("{:.1} MB", v["bytes"].as_u64().unwrap_or(0) as f64 / 1e6)
                } else {
                    num(v["items"].as_i64().unwrap_or(0))
                };
                lists += &format!("<tr><td>{} · {label}</td><td class=n>{size}</td><td class=\"n muted\">{}</td></tr>", e(names.get(src).map(String::as_str).unwrap_or("Playlist")), ago(v["fetched_at"].as_i64().unwrap_or(0)));
                if let Some(err) = v["last_error"].as_str() {
                    lists += &format!("<tr><td colspan=3 class=err>{}</td></tr>", e(err));
                }
            }
        }
        let m = &h["matching"];
        use jasktv_engine::matching::{CheckProgress, MatchResults};
        let builder = h["shared"]["builder"]["name"].as_str().map(|n| format!("<div class=sub style=margin-top:8px>{} builds the account's TMDB match table; every other server and device copies it.</div>", e(n))).unwrap_or_default();
        let svc = |name: &str, k: &str, detail: String| {
            let v = &h["services"][k];
            format!("<div class=row><span><span class=\"dot {}\"></span>&nbsp; {name} <span class=muted>{}</span></span><span class=v>{detail}</span></div>", if v["running"] == true { "ok" } else { "bad" }, e(v["version"].as_str().unwrap_or("")))
        };
        let sites: Vec<String> = self
            .services
            .prowlarr_indexers()
            .iter()
            .filter(|i| i["enabled"] != false)
            .filter_map(|i| i["name"].as_str().map(String::from))
            .collect();
        let addrs: String = link::lan_addresses()
            .iter()
            .map(|a| format!("<span class=chip>{}</span>", e(a)))
            .collect();
        // At a glance: small tiles, one line each.
        let (who, who_dot) = match self.link.status() {
            Status::SignedIn { email } => (e(&email), "ok"),
            Status::Pairing { .. } => ("Not signed in".into(), "warn"),
            Status::Waiting(m) => (e(&m), "warn"),
            Status::Standalone => ("No account".into(), ""),
        };
        let media = self.media.as_ref().map(|m| m.status()).unwrap_or_default();
        let downloads = self.library.as_ref().map(|l| l.list()).unwrap_or_default();
        let items = downloads["items"].as_array().cloned().unwrap_or_default();
        let (kept, queue) = (
            items.iter().filter(|i| i["state"] == "done").count(),
            items.iter().filter(|i| i["state"] != "done").count(),
        );
        let devices = self.lan.linked();
        let tile = |label: &str, value: String, href: &str| {
            format!("<a class=tile href=\"{href}\"><span>{label}</span><b>{value}</b></a>")
        };
        out += "<div class=strip>";
        out += &tile(
            "zedTV account",
            format!("<span class=\"dot {who_dot}\"></span> {who}"),
            &self.account_panel,
        );
        out += &tile(
            "Library",
            format!(
                "{} files · {} identified",
                num(media["files"].as_i64().unwrap_or(0)),
                num(media["matched"].as_i64().unwrap_or(0))
            ),
            "admin/library",
        );
        out += &tile(
            "Kept for devices",
            format!(
                "{kept} saved{}",
                if queue > 0 {
                    format!(" · {queue} downloading")
                } else {
                    String::new()
                }
            ),
            "admin/downloads",
        );
        out += &tile(
            "Devices connected",
            if devices.is_empty() {
                "None right now".into()
            } else {
                e(&devices.join(", "))
            },
            "#",
        );
        out += &tile(
            "Free space",
            downloads["free"]
                .as_u64()
                .map(|f| format!("{:.0} GB", f as f64 / 1e9))
                .unwrap_or("—".into()),
            "admin/downloads",
        );
        out += "</div>";

        // The server's own work: lists and matching on the left, services on the right.
        out += &format!("<div class=card style=margin-top:14px><h3><span class=\"dot ok\"></span>{} <span class=sub style=font-weight:400>v{} · {}</span></h3><div class=chips>{addrs}</div><div class=cols><div>",
            e(&link::device_name()), env!("CARGO_PKG_VERSION"), if update::staged_version().is_some() { "<form method=post action=admin/update style=display:inline><button class=ghost>Update ready · install</button></form>" } else { "up to date" });
        out += &format!("<div class=row><span>Access secret <span class=muted>(manual connection only — pairing by code needs none)</span></span><span class=v><code>{}</code></span></div>", e(&self.link.access_secret()));
        out += &if lists.is_empty() {
            "<div class=sub style=margin-top:12px>No provider lists yet: add a playlist on a device.</div>".to_string()
        } else {
            format!("<table><tr><th>Lists it keeps for devices</th><th class=n>Items</th><th class=n>Fetched</th></tr>{lists}</table>")
        };
        for (label, part, scan, checked_key, matched_key) in [
            (
                "Movie",
                "films",
                "film_scan",
                "films_checked",
                "films_matched",
            ),
            (
                "TV show",
                "shows",
                "show_scan",
                "shows_checked",
                "shows_matched",
            ),
        ] {
            let progress: CheckProgress =
                serde_json::from_value(m[part].clone()).unwrap_or_default();
            let results = MatchResults {
                checked: m[checked_key].as_u64().unwrap_or(0),
                matched: m[matched_key].as_u64().unwrap_or(0),
            };
            if progress.active {
                out += &format!("<div class=row style=margin-top:6px><span>Checking new or changed {part}</span><span class=v>{} of {}</span></div><div class=bar><i style=width:{}%></i></div>", num(progress.checked() as i64), num(progress.total as i64), progress.percent());
            } else {
                let status = match m[scan].as_str() {
                    Some("checking") => format!("Checking {part} catalogue…"),
                    Some("complete") => format!("{label} matching complete"),
                    Some("waiting") => format!("{label} matching waiting to retry"),
                    _ => String::new(),
                };
                if !status.is_empty() {
                    out += &format!("<div class=row style=margin-top:6px>{status}</div>");
                }
            }
            if results.checked > 0 {
                out += &format!("<div class=row><span>{label} match rate</span><span class=v>{}% · {} of {} checked</span></div><div class=sub>{} without a match</div>", results.match_rate(), num(results.matched as i64), num(results.checked as i64), num(results.without_match() as i64));
            }
        }
        out += &builder;
        out += "</div><div>";
        out += &svc(
            "Prowlarr",
            "prowlarr",
            if sites.is_empty() {
                "no torrent sites".into()
            } else {
                e(&sites.join(", "))
            },
        );
        out += &svc(
            "TorrServer",
            "torrserver",
            if h["services"]["torrserver"]["running"] == true {
                "streaming torrents".into()
            } else {
                "stopped".into()
            },
        );
        out += &format!("<div class=row><span><span class=\"dot ok\"></span>&nbsp; Library scan</span><span class=v>{} folders · every 30 min</span></div>", media["folders"].as_array().map(|a| a.len()).unwrap_or(0));
        let n = |k: &str| media[k].as_i64().unwrap_or(0);
        out += &format!("<div class=row><span><span class=\"dot {}\"></span>&nbsp; Skip intro &amp; credits</span><span class=v>{}</span></div>",
            if media["skips_tools"] == true { "ok" } else { "warn" },
            if media["skips_tools"] != true { "needs ffmpeg on this PC".to_string() }
            else if n("skips_checked") < n("files") { format!("looking: {} of {} files", num(n("skips_checked")), num(n("files"))) }
            else { format!("{} intros · {} credits", num(n("intros")), num(n("credits"))) });
        out += &format!(
            "<div class=actions>{}{}{}{}{}</div>",
            btn("refresh-lists", "Refresh lists"),
            btn("scan", "Scan library"),
            btn("restart/prowlarr", "Restart Prowlarr"),
            btn("restart/torrserver", "Restart TorrServer"),
            btn("trackers", "Add missing trackers")
        );
        out += "</div></div></div>";

        // Caches: one line.
        let size = |p: std::path::PathBuf| {
            fn walk(p: &std::path::Path, n: &mut u64, depth: u8) {
                if depth > 6 {
                    return;
                }
                let Ok(rd) = std::fs::read_dir(p) else { return };
                for e in rd.flatten() {
                    match e.metadata() {
                        Ok(m) if m.is_dir() => walk(&e.path(), n, depth + 1),
                        Ok(m) => *n += m.len(),
                        _ => {}
                    }
                }
            }
            let mut n = 0;
            walk(&p, &mut n, 0);
            format!("{:.1} GB", n as f64 / 1e9)
        };
        out += &format!("<div class=chips style=margin:12px\\ 4px><span class=muted style=font-size:12px>Caches</span><span class=chip>Posters {}</span><span class=chip>Title details {}</span><span class=chip>Provider lists {}</span><span class=chip>Torrents {}</span></div>",
            size(base_dir().join("cache").join("images")), size(base_dir().join("cache").join("meta")), size(base_dir().join("cache").join("provider")), size(base_dir().join("services").join("torrserver")));
        out += &settings_section(&self.link.synced(|s| s.settings.clone()));
        out
    }

    /// Paired devices (accountless first-connect): show a pairing code, list paired clients, revoke them.
    /// Revoking rotates the mesh key, so every other paired device must pair again.
    fn devices_page(&self) -> String {
        let mut out = String::new();
        out += "<div class=card><h3>Pair a device (no account needed)</h3><div class=sub>Show this code, then enter it on the client (Settings → Your server → Pair with code). It expires in 5 minutes and works once. Paired devices can use this server and mesh with it over the LAN or your tailnet. A client that finds this server on the network can also ask it to show a code below.</div>";
        if let Some((code, _)) = self.link.pairing_current() {
            let base = if let Some(p) = self.listen.rsplit(':').next() {
                format!("http://{}:{p}", lan_ip())
            } else {
                self.listen.clone()
            };
            let payload = format!("jasktv://pair?server={base}&code={code}");
            if let Ok(qr) = qrcode::QrCode::new(payload.as_bytes()) {
                let svg = qr
                    .render::<qrcode::render::svg::Color>()
                    .quiet_zone(true)
                    .min_dimensions(180, 180)
                    .build();
                out += &format!("<div style=\"background:#fff;padding:10px;border-radius:12px;width:200px;margin:10px 0\">{svg}</div>");
            }
            out += &format!("<div class=big>{code}</div><div class=sub>A device asked for this code — scan it with the other device's app, or read it to them / type it there.</div>");
        }
        out += "<form method=post action=admin/pair-code class=actions><input type=hidden name=back value=devices><button>Show a pairing code</button></form></div>";
        let ago = |at: i64| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let m = (now - at) / 60_000;
            match m {
                0 => "just now".to_string(),
                1..=59 => format!("{m} min ago"),
                60..=2879 => format!("{} h ago", m / 60),
                _ => format!("{} d ago", m / 1440),
            }
        };
        let clients = self.link.paired_clients();
        let mut rows = String::new();
        for (id, name, kind, created) in &clients {
            rows += &format!("<tr><td>{}</td><td>{}</td><td>{}</td><td class=n><form method=post action=admin/devices/revoke/{}><input type=hidden name=back value=devices><button class=\"ghost danger\">Revoke</button></form></td></tr>", escape(name), escape(kind), ago(*created), id);
        }
        out += &format!(
            "<h2>Paired devices</h2><div class=card>{}</div>",
            if clients.is_empty() {
                "<div class=sub>No devices paired yet. The access secret (`jasktv-core secret`) still works as the old way in.</div>".into()
            } else {
                format!("<table><tr><th>Device</th><th>Kind</th><th>Paired</th><th></th></tr>{rows}</table>")
            }
        );
        out
    }

    fn downloads_page(&self) -> String {
        let Some(l) = &self.library else {
            return "<p>No downloads.</p>".into();
        };
        let list = l.list();
        let e = |t: &str| escape(t);
        let mut out = format!("<p class=dim>Copies your devices asked this server to keep. Saved in <code>{}</code> · {}</p><table class=titles>",
            e(&l.dir().display().to_string()), list["free"].as_u64().map(|f| format!("{:.0} GB free", f as f64 / 1e9)).unwrap_or_default());
        let items = list["items"].as_array().cloned().unwrap_or_default();
        if items.is_empty() {
            out += "<tr><td class=dim>Nothing yet. On a phone or TV: Download → Save to Home library.</td></tr>";
        }
        for i in items {
            let title = match (i["season"].as_i64(), i["episode"].as_i64()) {
                (Some(s), Some(ep)) => {
                    format!("{} · S{s} E{ep}", i["title"].as_str().unwrap_or(""))
                }
                _ => i["title"].as_str().unwrap_or("").to_string(),
            };
            let (got, size) = (
                i["got"].as_u64().unwrap_or(0),
                i["size"].as_u64().unwrap_or(0),
            );
            let state = match i["state"].as_str().unwrap_or("") {
                "done" => format!("Saved · {:.1} GB", size as f64 / 1e9),
                "running" if size > 0 => format!(
                    "<progress value={got} max={size}></progress> {:.1} of {:.1} GB",
                    got as f64 / 1e9,
                    size as f64 / 1e9
                ),
                "running" => format!("Saving · {:.1} GB", got as f64 / 1e9),
                "incoming" => format!("Coming from {} · {:.1} of {:.1} GB", e(i["from"].as_str().unwrap_or("another device")), got as f64 / 1e9, size as f64 / 1e9),
                "paused" => format!("Paused · {:.1} GB", got as f64 / 1e9),
                "failed" => format!(
                    "<span class=warn>{}</span>",
                    e(i["error"].as_str().unwrap_or("Failed"))
                ),
                _ => "Waiting its turn".into(),
            };
            let poster = i["poster"]
                .as_str()
                .map(|p| format!("<img src=\"{}\">", e(p)))
                .unwrap_or_else(|| "<div class=noimg></div>".into());
            out += &format!("<tr><td>{poster}</td><td><b>{}</b> <span class=dim>{}</span><div>{state}</div></td><td><form method=post action=admin/download/remove>\
                <input type=hidden name=back value=downloads><input type=hidden name=id value=\"{}\"><button>Delete</button></form></td></tr>",
                e(&title), e(i["label"].as_str().unwrap_or("")), e(i["id"].as_str().unwrap_or("")));
        }
        out += "</table><script>setTimeout(()=>location.replace('admin/downloads'),5000)</script>";
        out
    }

    fn services_page(&self) -> String {
        let h = self.health(true);
        let mut out = String::from("<p class=dim>Programs this server runs for torrents: Prowlarr finds them, TorrServer streams and fetches them.</p><table>");
        if let Some(o) = h["services"].as_object() {
            for (k, v) in o {
                out += &format!("<tr><td><b>{k}</b> <span class=dim>{}</span></td><td>{}</td><td><form method=post action=admin/restart/{k}>\
                    <input type=hidden name=back value=services><button>Restart</button></form></td></tr>",
                    escape(v["version"].as_str().unwrap_or("")), if v["running"] == true { "<span class=ok>Running</span>" } else { "<span class=warn>Stopped</span>" });
            }
        }
        out += "</table>";
        let indexers = self.services.prowlarr_indexers();
        out += &format!("<h2>Torrent sites · {}</h2><table>", indexers.len());
        for i in &indexers {
            out += &format!(
                "<tr><td>{}</td></tr>",
                escape(i["name"].as_str().unwrap_or("?"))
            );
        }
        out += "</table><form method=post action=admin/trackers class=row><input type=hidden name=back value=services><button>Add the starter sites</button></form>";
        out
    }

    /// The page at core's address: sign-in while it isn't signed in, then where it stands. Never shows the secret.
    /// What the server's address shows. Anyone on the network can open it, so without the secret ([known]) it gives no
    /// sign-in code (whoever approved it would have the server, and its playlists, on their account) and no email.
    fn setup_page(&self, known: bool) -> String {
        const OPEN: &str = "<p>To set it up or open its dashboard: the zedTV icon by the clock on that computer, or \
            <code>jasktv-core dashboard</code> there.</p>";
        let body = match self.link.status() {
            Status::Pairing { .. } if !known => format!("<h2>Not signed in</h2><p>This server isn't on a zedTV account yet.</p>{OPEN}"),
            Status::SignedIn { .. } if !known => format!("<h2>Signed in</h2><p>Devices on the same zedTV account find this server on \
                their own.</p>{OPEN}"),
            Status::Standalone => "<p>This server isn't connected to a zedTV account (no <code>account_server</code> in its config). \
                Devices can still use it by the address printed in its console.</p>".to_string(),
            Status::Waiting(message) => format!("<p>{}</p>", escape(&message)),
            Status::Pairing { code, link, fingerprint } => {
                let qr = qrcode::QrCode::new(link.as_bytes()).map(|q| q.render::<qrcode::render::svg::Color>()
                    .min_dimensions(240, 240).dark_color(qrcode::render::svg::Color("#111"))
                    .light_color(qrcode::render::svg::Color("#fff")).build()).unwrap_or_default();
                format!("<h2>Sign this server in to your account</h2>\
                    <p>On a device that’s signed in: zedTV → Settings → <b>Account &amp; devices</b>, then scan this code.</p>\
                    <div class=qr>{qr}</div>\
                    <p>Or enter <b class=code>{} {}</b>. Your phone should show <b>{}</b>.</p>\
                    <p class=dim>The code changes every few minutes; this page shows the current one when reloaded.</p>",
                    &code[..4], &code[4..], escape(&fingerprint))
            }
            Status::SignedIn { email } => format!("<h2>Signed in</h2><p>This server is on the zedTV account <b>{}</b>. \
                Your signed-in devices find it on their own.</p>\
                <p class=dim>To open its dashboard: the zedTV icon by the clock on that computer, or <code>jasktv-core dashboard</code>.</p>", escape(&email)),
        };
        format!("<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>\
            <title>zedTV server</title><style>body{{font:16px/1.5 system-ui,sans-serif;max-width:560px;margin:40px auto;padding:0 16px;\
            background:#141413;color:#ecebe8}}h1{{font-size:22px}}.qr svg{{background:#fff;padding:12px;border-radius:12px}}\
            .code{{font-family:ui-monospace,monospace;letter-spacing:.1em}}.dim{{color:#a19d97;font-size:14px}}code{{color:#a19d97}}</style>\
            <h1>zedTV server {}</h1>{body}", env!("CARGO_PKG_VERSION"))
    }
}

/// The look shared with the account dashboard: neutral glass cards on a dark gradient.
const STYLE: &str = ":root{--bg:#0b0c0e;--panel:rgba(255,255,255,.055);--panel-2:rgba(255,255,255,.09);--line:rgba(255,255,255,.09);--ink:#f2f3f5;--ink-2:#a9adb5;--ink-3:#6f747d;--ok:#d9dde3;--warn:#e8c37a;--bad:#ee8b84;--radius:18px;color-scheme:dark}\
*{box-sizing:border-box}html,body{margin:0;color:var(--ink);font:15px/1.45 system-ui,-apple-system,'Segoe UI',Roboto,sans-serif}\
body{background:radial-gradient(1200px 600px at 15% -10%,#22252b 0%,transparent 60%),radial-gradient(900px 500px at 100% 0%,#1a1c21 0%,transparent 55%),var(--bg);min-height:100vh}\
header{display:flex;align-items:center;gap:14px;padding:20px 24px 6px;max-width:1180px;margin:0 auto;flex-wrap:wrap}header h1{font-size:20px;font-weight:750;letter-spacing:-.01em;margin:0}\
nav{display:flex;gap:4px;background:var(--panel);border:1px solid var(--line);border-radius:999px;padding:4px}nav a{color:var(--ink-2);padding:7px 14px;border-radius:999px;text-decoration:none;font-weight:600;font-size:14px}\
nav a[aria-current=page]{background:var(--panel-2);color:var(--ink)}.who{margin-left:auto;color:var(--ink-2);font-size:13px;display:flex;gap:12px;align-items:center}\
main{max-width:1180px;margin:0 auto;padding:4px 24px 56px}h2{font-size:13px;font-weight:650;color:var(--ink-2);text-transform:uppercase;letter-spacing:.08em;margin:26px 4px 12px}\
.grid{display:grid;gap:14px;grid-template-columns:repeat(auto-fill,minmax(340px,1fr))}.card{background:var(--panel);border:1px solid var(--line);border-radius:var(--radius);padding:18px;backdrop-filter:blur(18px)}\
.card h3{margin:0;font-size:17px;font-weight:700;display:flex;align-items:center;gap:10px}.sub{color:var(--ink-2);font-size:13px;margin-top:2px}.big{font-size:28px;font-weight:750;margin-top:6px}\
.chips{display:flex;flex-wrap:wrap;gap:6px;margin-top:10px}.chip{background:var(--panel-2);border:1px solid var(--line);border-radius:999px;padding:2px 10px;font-size:12px;color:var(--ink-2)}\
.dot{width:9px;height:9px;border-radius:50%;background:var(--ink-3);flex:none;display:inline-block}.dot.ok{background:var(--ok);box-shadow:0 0 10px rgba(255,255,255,.35)}.dot.warn{background:var(--warn)}.dot.bad{background:var(--bad)}\
table{width:100%;border-collapse:collapse;margin-top:12px;font-size:13px}td,th{text-align:left;padding:6px 4px;border-top:1px solid var(--line);vertical-align:middle}th{color:var(--ink-3);font-weight:600}\
td.n,th.n{text-align:right;font-variant-numeric:tabular-nums}.err,.warn{color:var(--bad)}.muted,.dim{color:var(--ink-3)}.ok{color:var(--ok)}\
.row{display:flex;justify-content:space-between;align-items:center;gap:12px;padding:9px 0;border-top:1px solid var(--line);font-size:14px}.row .v{color:var(--ink-2);text-align:right;overflow-wrap:anywhere}\
.actions{display:flex;flex-wrap:wrap;gap:8px;margin-top:14px}.actions form{margin:0}\
input,select{background:rgba(0,0,0,.35);border:1px solid var(--line);color:var(--ink);border-radius:12px;padding:8px 12px;font:inherit}input:focus,select:focus{outline:none;border-color:rgba(255,255,255,.4)}\
button{background:var(--ink);color:#0b0c0e;border:0;border-radius:999px;padding:9px 16px;font:600 14px system-ui,sans-serif;cursor:pointer}\
button.ghost,.ghostlink{background:var(--panel-2);color:var(--ink);border:1px solid var(--line);padding:6px 12px;font-size:13px;border-radius:999px;text-decoration:none}button.danger{background:transparent;color:var(--bad);border:1px solid rgba(238,139,132,.35);padding:6px 12px;font-size:13px}\
.bar{height:6px;background:var(--panel-2);border-radius:99px;overflow:hidden;margin-top:6px}.bar>i{display:block;height:100%;background:var(--ink-2)}progress{width:100%;accent-color:#ccc}\
.notice{background:var(--panel-2);border:1px solid var(--line);border-radius:12px;padding:10px 14px;margin:14px 0;font-size:14px}a{color:var(--ink-2)}code{color:var(--ink-2)}\
.kv td{border-top:1px solid var(--line);padding:5px 4px}.kv td:first-child{color:var(--ink-2);width:45%}.kv td:last-child{overflow-wrap:anywhere}\
.titles img,.noimg{width:40px;height:60px;border-radius:6px;object-fit:cover;background:var(--panel-2);display:block}\
.masonry{columns:3 320px;column-gap:14px}.masonry .card{break-inside:avoid;margin-bottom:14px}.card .row:first-of-type{border-top:0}.strip{display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:10px;margin-top:16px}.tile{background:var(--panel);border:1px solid var(--line);border-radius:14px;padding:10px 14px;text-decoration:none;color:var(--ink);display:block}.tile:hover{background:var(--panel-2)}.tile>span{display:block;color:var(--ink-3);font-size:12px}.tile b{display:block;font-size:14px;font-weight:600;margin-top:2px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}.cols{display:grid;grid-template-columns:1.3fr 1fr;gap:28px}@media(max-width:860px){.cols{grid-template-columns:1fr}}@media(max-width:560px){header,main{padding-left:16px;padding-right:16px}.grid{grid-template-columns:1fr}.who{margin-left:0;width:100%}}";

/// The settings your devices sync, as people read them: by topic with plain names and values, the per-device ones
/// as one Phone / Tablet / TV table, credentials masked to their last four characters, and internal state (recent
/// searches) left out.
fn settings_section(settings: &std::collections::BTreeMap<String, Value>) -> String {
    fn mask(v: &str) -> String {
        let tail: String = v
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if v.chars().count() <= 6 {
            "Set".into()
        } else {
            format!("Set · ••••{tail}")
        }
    }
    // "YEAR" → "Year", "PROVIDER" → "Provider".
    fn word(t: &str) -> String {
        if t.chars().all(|c| c.is_ascii_uppercase() || c == '_') && t.len() > 3 {
            let l = t.replace('_', " ").to_lowercase();
            let mut c = l.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        } else {
            t.to_string()
        }
    }
    let raw = |k: &str| {
        settings.get(k).map(|v| match v {
            Value::String(t) if t.starts_with('[') || t.starts_with('{') => {
                serde_json::from_str(t).unwrap_or(v.clone())
            }
            _ => v.clone(),
        })
    };
    let text = |k: &str| -> Option<String> {
        let v = raw(k)?;
        Some(match &v {
            Value::Null => return None,
            Value::Bool(b) => {
                if *b {
                    "On".into()
                } else {
                    "Off".into()
                }
            }
            Value::String(t) if t.trim().is_empty() => return None,
            Value::String(t) => word(t),
            Value::Number(n) => n.to_string(),
            Value::Array(a) => {
                let items: Vec<String> = a
                    .iter()
                    .filter_map(|x| match x {
                        Value::String(t) if !t.is_empty() => Some(word(t)),
                        Value::Object(o) => o.get("name").and_then(Value::as_str).map(String::from),
                        _ => None,
                    })
                    .collect();
                if items.is_empty() {
                    return None;
                }
                items.join(", ")
            }
            Value::Object(o) => o
                .get("name")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| "Set".into()),
        })
    };
    let secret = |k: &str| {
        raw(k)
            .and_then(|v| v.as_str().map(String::from))
            .filter(|t| !t.is_empty())
            .map(|t| mask(&t))
    };
    let count = |k: &str, what: &str| {
        raw(k)
            .and_then(|v| v.as_array().map(|a| a.len()))
            .filter(|n| *n > 0)
            .map(|n| format!("{n} {what}"))
    };
    let mins = |k: &str| text(k).map(|t| format!("{t} min"));
    let mut used: std::collections::HashSet<String> =
        ["recentSearches"].iter().map(|s| s.to_string()).collect();
    let mut topic = |title: &str, rows: Vec<(&str, &str, Option<String>)>| -> String {
        let rows: String = rows
            .into_iter()
            .filter_map(|(k, label, v)| {
                used.insert(k.to_string());
                v.map(|v| {
                    format!(
                        "<div class=row><span>{}</span><span class=v>{}</span></div>",
                        escape(label),
                        escape(&v)
                    )
                })
            })
            .collect();
        if rows.is_empty() {
            String::new()
        } else {
            format!("<div class=card><h3>{}</h3>{rows}</div>", escape(title))
        }
    };
    let resize = text("resizeMode").map(|m| match m.as_str() {
        "0" => "Fit".into(),
        "3" => "Fill".into(),
        "4" => "Stretch".into(),
        o => o.to_string(),
    });
    let nas = raw("nas").and_then(|v| {
        v.as_array().and_then(|a| {
            a.iter()
                .find_map(|x| x.as_str().filter(|t| !t.is_empty()).map(String::from))
        })
    });
    let mut cards = String::new();
    cards += &topic(
        "Browsing",
        vec![
            ("moviesEnabled", "Movies tab", text("moviesEnabled")),
            ("seriesEnabled", "TV shows tab", text("seriesEnabled")),
            ("liveEnabled", "Live TV tab", text("liveEnabled")),
            (
                "catalogueLanguages",
                "Languages",
                text("catalogueLanguages").or(Some("All".into())),
            ),
            ("catalogueSort", "Sort", text("catalogueSort")),
            (
                "catalogueUnavailable",
                "Titles not on your playlists",
                text("catalogueUnavailable"),
            ),
            (
                "catalogueUnknown",
                "Titles TMDB doesn't know",
                text("catalogueUnknown"),
            ),
            (
                "hiddenCategories",
                "Hidden categories",
                count("hiddenCategories", "hidden"),
            ),
            (
                "shownCategories",
                "Chosen categories",
                count("shownCategories", "chosen"),
            ),
        ],
    );
    cards += &topic(
        "Live TV",
        vec![
            ("liveRegions", "Regions", text("liveRegions")),
            ("channelLayout", "Channels", text("channelLayout")),
            (
                "phoneLiveLayout",
                "Channels on phones",
                text("phoneLiveLayout"),
            ),
            ("channelSort", "Channel order", text("channelSort")),
            (
                "resumeLastChannel",
                "Resume last channel",
                text("resumeLastChannel"),
            ),
            ("livePause", "Pause live TV", text("livePause")),
            (
                "guidePreviewVideo",
                "Guide preview",
                text("guidePreviewVideo"),
            ),
            (
                "guidePreviewSound",
                "Guide preview sound",
                text("guidePreviewSound"),
            ),
        ],
    );
    cards += &topic(
        "Sports",
        vec![("followedSports", "Following", text("followedSports"))],
    );
    cards += &topic(
        "Recording",
        vec![
            ("recordPadStart", "Start early", mins("recordPadStart")),
            ("recordPadEnd", "End late", mins("recordPadEnd")),
            (
                "recordAutoSwitch",
                "Switch to recordings",
                text("recordAutoSwitch"),
            ),
            ("nas", "Network folder", nas),
            ("nasAutoSync", "Sync recordings", text("nasAutoSync")),
        ],
    );
    cards += &topic(
        "Playback",
        vec![
            ("resizeMode", "Picture", resize),
            ("subtitles", "Subtitles", text("subtitles")),
            (
                "language",
                "Audio language",
                text("language").or(Some("Default".into())),
            ),
        ],
    );
    cards += &topic("Appearance", vec![("theme", "Theme", text("theme"))]);
    cards += &topic(
        "Services",
        vec![
            ("tmdbKey", "TMDB key", secret("tmdbKey")),
            ("omdbKey", "OMDb key", secret("omdbKey")),
            ("mdblistKey", "MDBList key", secret("mdblistKey")),
            (
                "prowlarrUrl",
                "Prowlarr",
                text("prowlarrUrl").or(Some("This server's".into())),
            ),
            ("prowlarrKey", "Prowlarr key", secret("prowlarrKey")),
            (
                "torrServerUrl",
                "TorrServer",
                text("torrServerUrl").or(Some("This server's".into())),
            ),
            (
                "stremioAddons",
                "Stremio add-ons",
                count("stremioAddons", "added").or(Some("None".into())),
            ),
        ],
    );
    // Per kind of device: one table, a column each.
    let kinds = [("phone", "Phone"), ("tablet", "Tablet"), ("tv", "TV")];
    let mut names: Vec<String> = settings
        .keys()
        .filter_map(|k| {
            k.split_once('.')
                .filter(|(d, _)| kinds.iter().any(|(x, _)| x == d))
                .map(|(_, n)| n.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    for k in settings.keys().filter(|k| k.contains('.')) {
        used.insert(k.clone());
    }
    let label = |n: &str| match n {
        "autoRotate" => "Rotate with the device".to_string(),
        "glass" => "Glass".into(),
        "uiScale" => "Size".into(),
        o => o.to_string(),
    };
    if !names.is_empty() {
        cards += &format!(
            "<div class=card><h3>Per device</h3><table><tr><th></th>{}</tr>{}</table></div>",
            kinds
                .iter()
                .map(|(_, l)| format!("<th>{l}</th>"))
                .collect::<String>(),
            names
                .iter()
                .map(|n| format!(
                    "<tr><td class=muted>{}</td>{}</tr>",
                    escape(&label(n)),
                    kinds
                        .iter()
                        .map(|(d, _)| format!(
                            "<td>{}</td>",
                            escape(
                                &text(&format!("{d}.{n}"))
                                    .map(|t| word(&t))
                                    .unwrap_or("—".into())
                            )
                        ))
                        .collect::<String>()
                ))
                .collect::<String>()
        );
    }
    // Anything newer than this page: listed plainly so nothing is hidden.
    let other: Vec<(String, String)> = settings
        .keys()
        .filter(|k| !used.contains(*k))
        .map(|k| {
            (
                k.clone(),
                if k.to_lowercase().contains("key") || k.to_lowercase().contains("pass") {
                    secret(k).unwrap_or("Set".into())
                } else {
                    text(k).unwrap_or("—".into())
                },
            )
        })
        .collect();
    if !other.is_empty() {
        cards += &format!(
            "<div class=card><h3>Other</h3>{}</div>",
            other
                .iter()
                .map(|(k, v)| format!(
                    "<div class=row><span>{}</span><span class=v>{}</span></div>",
                    escape(k),
                    escape(v)
                ))
                .collect::<String>()
        );
    }
    if cards.is_empty() {
        return "<h2>Settings from your devices</h2><div class=card><div class=sub>None yet.</div></div>".into();
    }
    format!("<h2>Settings from your devices</h2><div class=masonry>{cards}</div><p class=muted style=\"margin:10px 4px;font-size:12px\">Synced through your zedTV account. Keys show only their last four characters.</p>")
}

/// A few bits to keep two exports at once from sharing a file name.
fn rand_suffix() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed) % 1000
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("header")
}

/// An address core hands out, as the asker can use it: one of core's own ("/media/…") starts with the asker's token.
pub(crate) fn located(prefix: &str, target: &str) -> String {
    if target.starts_with('/') {
        format!("{prefix}{target}")
    } else {
        target.to_string()
    }
}

fn json_response(v: Value) -> Reply { json_text(v.to_string()) }

fn json_text(v: String) -> Reply {
    Response::from_string(v)
        .with_header(header("Content-Type", "application/json; charset=utf-8"))
}

fn html(text: String) -> Reply {
    Response::from_string(text).with_header(header("Content-Type", "text/html; charset=utf-8"))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn decode(s: &str) -> String {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(q: &str) -> HashMap<String, String> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (decode(k), decode(v)),
            None => (decode(p), String::new()),
        })
        .collect()
}

/// `jasktv-core compare-matches <app database> [per kind]`: runs core's matcher over a sample of the app's own film
/// matches (each kind: matched by id, by title and year, ambiguous, unmatched) and lists where they disagree.
/// Needs the TMDB key in JASKTV_TMDB_KEY. Makes real TMDB requests (about 4 × per kind).
fn compare_matches(link: Arc<Link>, args: Vec<String>) {
    let db_path = args
        .first()
        .unwrap_or_else(|| fail("usage: compare-matches <app database> [per kind]"));
    let per: usize = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(25);
    let key = std::env::var("JASKTV_TMDB_KEY").unwrap_or_else(|_| fail("set JASKTV_TMDB_KEY"));
    let tmp = std::env::temp_dir().join(format!("jasktv-compare-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let provider = provider::Provider::new(tmp.join("provider"), link.clone(), true);
    let m = matcher::Matcher::new(tmp.join("core.db"), link, provider, false)
        .unwrap_or_else(|e| fail(&e));
    let app =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap_or_else(|e| fail(&e.to_string()));
    let (mut same, mut total) = (0, 0);
    for kind in [
        "validated-provider-tmdb",
        "exact-title-year",
        "ambiguous",
        "unmatched",
    ] {
        let mut st = app.prepare("SELECT m.name, m.year, m.tmdbId, l.tmdbId FROM movie_identity_matches l JOIN movies m
            ON m.sourceId = l.sourceId AND m.streamId = l.streamId WHERE l.provenance = ? AND l.manual = 0 ORDER BY random() LIMIT ?").unwrap();
        let rows: Vec<(String, Option<i32>, Option<String>, Option<i64>)> = st
            .query_map(rusqlite::params![kind, per as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        let mut agree = 0;
        for (name, year, hint, want) in &rows {
            match m.check(&key, name, *year, hint.as_deref()) {
                Ok((got, how)) if got == *want && how == kind => agree += 1,
                Ok((got, how)) => println!("  {kind}: {name:?} → app {want:?}, core {got:?} {how}"),
                Err(e) => println!("  {kind}: {name:?} → error {e}"),
            }
        }
        println!("{kind}: {agree} of {} agree", rows.len());
        same += agree;
        total += rows.len();
    }
    println!("overall: {same} of {total}");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The Xtream playlists on the account, by source key.
fn m_sources(link: &Link) -> Vec<String> {
    link.synced(|s| {
        s.playlists
            .values()
            .filter(|p| p["kind"].as_str() == Some("XTREAM"))
            .map(|p| {
                provider::source_key(
                    "XTREAM",
                    p["url"].as_str().unwrap_or(""),
                    p["username"].as_str().unwrap_or(""),
                )
            })
            .collect()
    })
}

/// Adds the services to jasktv-core.json (keeping everything else in it).
fn write_config_services(names: &[String]) {
    let path = base_dir().join("jasktv-core.json");
    let mut v: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}));
    v["services"] = json!(names);
    // Core reaches the services it runs on this machine.
    if names.iter().any(|n| n == "prowlarr") && v["prowlarr_url"].as_str().unwrap_or("").is_empty()
    {
        v["prowlarr_url"] = json!(format!("http://127.0.0.1:{}", services::PROWLARR_PORT));
    }
    // Write beside the config and rename over it, so a crash mid-write can never leave a truncated
    // (empty) JSON behind for the next start to trip over — the same failure the client's seed write
    // had on Android.
    let body = serde_json::to_string_pretty(&v).unwrap_or_default();
    let tmp = path.with_extension("json.tmp");
    let written = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &path)
    })();
    if let Err(e) = written {
        fail(&format!("can't write {}: {e}", path.display()));
    }
}

/// Start/stop/restart/uninstall the OS service `install-service` created, without digging through
/// Task Scheduler or systemctl: `jasktv-core start-service|stop-service|restart-service|uninstall-service`.
fn service_ctl(action: &str) {
    #[cfg(target_os = "linux")]
    {
        let root = std::env::var("USER").map(|u| u == "root").unwrap_or(false)
            || std::env::var("HOME").map(|h| h == "/root").unwrap_or(false);
        let scope: &[&str] = if root { &[] } else { &["--user"] };
        let run = |args: &[&str]| {
            std::process::Command::new("systemctl")
                .args(scope)
                .args(args)
                .status()
                .is_ok_and(|s| s.success())
        };
        let ok = match action {
            "start-service" => run(&["start", "jasktv-core"]),
            "stop-service" => run(&["stop", "jasktv-core"]),
            "restart-service" => run(&["restart", "jasktv-core"]),
            _ => {
                let _ = run(&["disable", "--now", "jasktv-core"]);
                let dir = if root {
                    std::path::PathBuf::from("/etc/systemd/system")
                } else {
                    std::path::Path::new(
                        &std::env::var("HOME").unwrap_or_else(|_| fail("HOME isn't set")),
                    )
                    .join(".config/systemd/user")
                };
                let _ = std::fs::remove_file(dir.join("jasktv-core.service"));
                run(&["daemon-reload"])
            }
        };
        eprintln!(
            "jasktv-core: {} {}",
            action,
            if ok {
                "done"
            } else {
                "failed (run install-service first; admin may be needed)"
            }
        );
    }
    #[cfg(windows)]
    {
        let run = |args: &[&str]| {
            std::process::Command::new(args[0])
                .args(&args[1..])
                .status()
                .is_ok_and(|s| s.success())
        };
        let ok = match action {
            "start-service" => run(&["schtasks", "/Run", "/TN", "jasktv-core"]),
            "stop-service" => run(&["schtasks", "/End", "/TN", "jasktv-core"]),
            "restart-service" => {
                run(&["schtasks", "/End", "/TN", "jasktv-core"]);
                run(&["schtasks", "/Run", "/TN", "jasktv-core"])
            }
            _ => {
                let deleted = run(&["schtasks", "/Delete", "/TN", "jasktv-core", "/F"]);
                for name in ["jasktv-core", "jaskTV TorrServer", "jaskTV Prowlarr"] {
                    run(&[
                        "netsh",
                        "advfirewall",
                        "firewall",
                        "delete",
                        "rule",
                        &format!("name={name}"),
                    ]);
                }
                deleted
            }
        };
        eprintln!(
            "jasktv-core: {} {}",
            action,
            if ok {
                "done"
            } else {
                "failed (run install-service first, from an administrator terminal)"
            }
        );
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = action;
        eprintln!("jasktv-core: service control isn't available on this platform; see install-service's output for the manual commands");
    }
}

/// Starts core with the machine: a systemd user service on Linux (survives logout with lingering), a hidden launcher
/// in the Startup folder on Windows.
fn install_service(role: &str) {
    let exe = std::env::current_exe().unwrap_or_else(|e| fail(&e.to_string()));
    #[cfg(target_os = "linux")]
    {
        // Low priority for CPU and disk, so whatever else the machine runs comes first; a helper also gets a CPU and
        // memory cap (it shares a box, e.g. a VPS with a game server).
        let mut limits = String::from("Nice=10\nIOSchedulingClass=idle\n");
        if role == "helper" {
            limits.push_str("CPUQuota=100%\nMemoryMax=1G\n");
        }
        let root = std::env::var("USER").map(|u| u == "root").unwrap_or(false)
            || std::env::var("HOME").map(|h| h == "/root").unwrap_or(false);
        let unit = format!("[Unit]\nDescription=jasktv-core\nAfter=network-online.target\nWants=network-online.target\n\n\
            [Service]\nExecStart={}\nWorkingDirectory={}\nRestart=on-failure\nRestartSec=10\n{limits}\n[Install]\nWantedBy={}\n",
            exe.display(), base_dir().display(), if root { "multi-user.target" } else { "default.target" });
        let (dir, scope): (std::path::PathBuf, &[&str]) = if root {
            ("/etc/systemd/system".into(), &[])
        } else {
            let home = std::env::var("HOME").unwrap_or_else(|_| fail("HOME isn't set"));
            (
                std::path::Path::new(&home).join(".config/systemd/user"),
                &["--user"],
            )
        };
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("jasktv-core.service"), unit)
            .unwrap_or_else(|e| fail(&e.to_string()));
        let systemctl = |args: &[&str]| {
            std::process::Command::new("systemctl")
                .args(scope)
                .args(args)
                .status()
                .is_ok_and(|s| s.success())
        };
        if systemctl(&["daemon-reload"]) && systemctl(&["enable", "--now", "jasktv-core"]) {
            eprintln!(
                "jasktv-core: installed and started (systemctl {}status jasktv-core).",
                if root { "" } else { "--user " }
            );
        } else {
            eprintln!(
                "jasktv-core: wrote {}; start it with: systemctl {}enable --now jasktv-core",
                dir.join("jasktv-core.service").display(),
                if root { "" } else { "--user " }
            );
        }
        if !root {
            eprintln!(
                "To keep it running when you're logged out: sudo loginctl enable-linger $USER"
            );
        }
    }
    #[cfg(windows)]
    {
        // Needs an administrator terminal: a boot task (runs with nobody signed in) and firewall rules can't be made
        // otherwise. `net session` only succeeds as administrator.
        let admin = std::process::Command::new("net")
            .arg("session")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !admin {
            fail("run this from an administrator terminal (right-click Terminal → Run as administrator), once");
        }
        let dir = base_dir();
        // The launcher keeps core's output in core.log (a boot task has no console).
        let launcher = dir.join("run-core.cmd");
        std::fs::write(&launcher, RUN_CORE_CMD).unwrap_or_else(|e| fail(&e.to_string()));
        let run = |args: &[&str]| {
            std::process::Command::new(args[0])
                .args(&args[1..])
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        let task = format!("cmd.exe /c \"\"{}\"\"", launcher.display());
        if !run(&[
            "schtasks",
            "/Create",
            "/F",
            "/TN",
            "jasktv-core",
            "/SC",
            "ONSTART",
            "/RU",
            "SYSTEM",
            "/RL",
            "HIGHEST",
            "/TR",
            &task,
        ]) {
            fail("couldn't create the startup task");
        }
        // Firewall: allow core and the services core runs, on private networks only. Windows' own "Block" rules from a
        // dismissed prompt are named after the program; those go.
        let programs = [
            ("jasktv-core", exe.clone()),
            (
                "jaskTV TorrServer",
                dir.join(r"services\torrserver\TorrServer.exe"),
            ),
            (
                "jaskTV Prowlarr",
                dir.join(r"services\prowlarr\Prowlarr\Prowlarr.exe"),
            ),
        ];
        for (name, program) in &programs {
            let file = program
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_default();
            run(&[
                "netsh",
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                &format!("name={file}"),
            ]);
            run(&[
                "netsh",
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                &format!("name={name}"),
            ]);
            let ok = run(&[
                "netsh",
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name={name}"),
                "dir=in",
                "action=allow",
                &format!("program={}", program.display()),
                "profile=private",
                "enable=yes",
            ]);
            eprintln!(
                "firewall: {} {}",
                if ok { "allowed" } else { "couldn't allow" },
                program.display()
            );
        }
        // The old login launcher, if there is one: the boot task replaces it.
        if let Ok(appdata) = std::env::var("APPDATA") {
            let _ = std::fs::remove_file(
                std::path::Path::new(&appdata)
                    .join(r"Microsoft\Windows\Start Menu\Programs\Startup\jasktv-core.vbs"),
            );
        }
        // A Start-menu shortcut to the tray, so the server is findable like any app (search
        // "zedTV Server"); the tray's Start/Stop items drive the service task above.
        let tray_exe = dir.join("jasktv-tray.exe");
        if tray_exe.exists() {
            if let Ok(appdata) = std::env::var("APPDATA") {
                let lnk = std::path::Path::new(&appdata)
                    .join(r"Microsoft\Windows\Start Menu\Programs\jaskTV Server.lnk");
                let ps = format!("$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); $s.TargetPath='{}'; $s.WorkingDirectory='{}'; $s.Description='zedTV Server tray (status; the server runs as a service)'; $s.Save()", lnk.display(), tray_exe.display(), dir.display());
                let _ = std::process::Command::new("powershell")
                    .args(["-NoProfile", "-Command", &ps])
                    .status();
            }
        }
        eprintln!("jasktv-core: starts with Windows now (task \"jasktv-core\"), signed in or not.");
        eprintln!("Start it now without restarting: schtasks /Run /TN jasktv-core   (stop any copy already running first)");
        eprintln!("To undo: schtasks /Delete /TN jasktv-core /F, and remove the three \"jasktv-core\"/\"zedTV …\" firewall rules.");
    }
    let _ = exe;
}

/// Opens the live connection. Each step has a limit: `tungstenite::connect` has none, so a network that went away half way
/// through left it waiting for good.
fn open_live(request: tungstenite::handshake::client::Request) -> Result<Live, tungstenite::Error> {
    use std::net::ToSocketAddrs;
    let late = || tungstenite::Error::Io(std::io::ErrorKind::TimedOut.into());
    let host = request.uri().host().unwrap_or("").trim_matches(['[', ']']).to_string();
    let port = request.uri().port_u16().unwrap_or(if request.uri().scheme_str() == Some("ws") { 80 } else { 443 });
    let mut last = late();
    for at in (host.as_str(), port).to_socket_addrs()? {
        let stream = match std::net::TcpStream::connect_timeout(&at, Duration::from_secs(10)) {
            Ok(s) => s,
            Err(e) => {
                last = e.into();
                continue;
            }
        };
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(15)))?;
        stream.set_write_timeout(Some(Duration::from_secs(15)))?;
        return match tungstenite::client_tls(request, stream) {
            Ok((ws, _)) => Ok(ws),
            Err(tungstenite::HandshakeError::Failure(e)) => Err(e),
            Err(tungstenite::HandshakeError::Interrupted(_)) => Err(late()),
        };
    }
    Err(last)
}
type Live = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

/// Core's live connection to the account server (the same one the apps hold): whenever records change, core reads
/// them and runs any command for it (collection "cmd", key "<core id>/<id>", value {action, at, …}), then writes the
/// command back with {done, ok, message}. A command older than five minutes is answered "expired", never run, so a
/// core coming back after a while (or reading the account from the start) doesn't replay old ones. `cleanup` is the
/// file holding pending room cleanups, and `rounds` caps connection attempts (None in the app, one in a test).
fn live(core: Arc<Core>, cleanup: &std::path::Path, rounds: Option<usize>) {
    use std::time::Instant;
    use tungstenite::client::IntoClientRequest;
    let mut backoff = 5;
    let mut cleanup_retried = false;
    let mut left = rounds;
    loop {
        if left == Some(0) { return; }
        if let Some(n) = left.as_mut() { *n -= 1; }
        let Some((base, token)) = core.link.live_target() else {
            if left == Some(0) { return; }
            std::thread::sleep(Duration::from_secs(10));
            continue;
        };
        // A host that quit or crashed before its room end reached the account server left its code on disk.
        // Retry it once this core has a signed-in account, without waiting for a room frame that may never come.
        if !cleanup_retried {
            cleanup_retried = true;
            crate::rooms::net::retry_cleanup(&core, cleanup);
        }
        let url = format!(
            "{}/v1/live",
            base.replacen("https://", "wss://", 1)
                .replacen("http://", "ws://", 1)
        );
        let mut request = match url.as_str().into_client_request() {
            Ok(r) => r,
            Err(e) => {
                eprintln!("live: {e}");
                return;
            }
        };
        if let Ok(v) = format!("Bearer {token}").parse() {
            request.headers_mut().insert("Authorization", v);
        }
        match open_live(request) {
            Ok(mut ws) => {
                backoff = 5;
                // Read until nothing more comes for this long; the wait for the next is the Waiter's.
                let timeout = Some(Duration::from_millis(50));
                match ws.get_mut() {
                    tungstenite::stream::MaybeTlsStream::Plain(s) => {
                        let _ = s.set_read_timeout(timeout);
                    }
                    tungstenite::stream::MaybeTlsStream::Rustls(s) => {
                        let _ = s.get_mut().set_read_timeout(timeout);
                    }
                    _ => {}
                }
                let Some(waiter) = relay::Waiter::new() else {
                    if left == Some(0) { return; }
                    std::thread::sleep(Duration::from_secs(30));
                    continue;
                };
                relay::connected();
                let beat = Duration::from_secs(25);
                let (mut heard, mut pinged) = (Instant::now(), Instant::now());
                'open: loop {
                    for m in relay::outgoing(&core) {
                        if ws.send(tungstenite::Message::Text(m)).is_err() {
                            break 'open;
                        }
                    }
                    // Everything there is, before the wait: some of it may be in the connection's own buffers already.
                    loop {
                        let text = match ws.read() {
                            Ok(tungstenite::Message::Text(text)) => text,
                            Ok(_) => {
                                heard = Instant::now();
                                continue;
                            }
                            Err(tungstenite::Error::Io(e))
                                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
                            {
                                break;
                            }
                            Err(_) => break 'open,
                        };
                        heard = Instant::now();
                        // A push carries the records themselves: take them in as they are. Reading the account
                        // back after every push (as core did) cost the account server two requests per core
                        // for every write any device made. Only a gap (a push core can't place) reads it.
                        if text.contains("\"t\":\"records\"") {
                            if !core.link.take_pushed(&text) {
                                core.link.catch_up_now();
                            }
                            run_commands(&core);
                            crate::integrations::trigger(&core, "account-sync");
                        } else if text.contains("\"t\":\"hello\"") {
                            // (Re)connected: catch up on whatever was missed while away.
                            core.link.catch_up_now();
                            run_commands(&core);
                            core.link.refresh_asks();
                            // A cleanup that failed while the account server was unreachable is tried again once.
                            crate::rooms::net::retry_cleanup(&core, cleanup);
                            crate::integrations::trigger(&core, "account-sync");
                        } else if text.contains("\"t\":\"asks\"") {
                            core.link.refresh_asks();
                        } else if text.contains("\"t\":\"presence\"") {
                            relay::received(&core, &text);
                        } else if text.contains("\"t\":\"room\"") {
                            crate::rooms::net::heard(&core, &text);
                        }
                    }
                    // Quiet: keep the connection alive (the server answers "ping" with "pong"); give up after a minute
                    // and more of silence.
                    if heard.elapsed() > beat * 3 {
                        break;
                    }
                    if heard.elapsed() >= beat && pinged.elapsed() >= beat {
                        pinged = Instant::now();
                        if ws.send(tungstenite::Message::Text("ping".into())).is_err() {
                            break;
                        }
                    }
                    let stream = match ws.get_ref() {
                        tungstenite::stream::MaybeTlsStream::Plain(s) => s,
                        tungstenite::stream::MaybeTlsStream::Rustls(s) => s.get_ref(),
                        _ => break,
                    };
                    waiter.wait(stream, beat.min(relay::until_next()));
                }
            }
            Err(tungstenite::Error::Http(r)) if r.status() == 401 => {
                std::thread::sleep(Duration::from_secs(30));
            }
            Err(e) => {
                eprintln!("live: can't reach the account server: {e}");
            }
        }
        if left == Some(0) { return; }
        std::thread::sleep(Duration::from_secs(backoff));
        backoff = (backoff * 2).min(120);
    }
}

/// Runs the commands for this core that the account's records hold (read in by the caller).
fn run_commands(core: &Core) {
    for (key, mut cmd) in core.link.take_commands() {
        let age = core.link.server_now() - cmd["at"].as_i64().unwrap_or(0);
        let action = cmd["action"].as_str().unwrap_or("").to_string();
        let result: Result<String, String> = if !(0..5 * 60_000).contains(&age) {
            Err("expired before this core saw it".into())
        } else {
            match action.as_str() {
                "refresh-lists" => {
                    core.provider.refresh_now();
                    Ok("refreshing every list now".into())
                }
                "restart" => match cmd["service"].as_str().and_then(services::Kind::from_name) {
                    Some(k) => core.services.restart(k),
                    None => Err("unknown service".into()),
                },
                "add-trackers" => core.services.add_starter_trackers(),
                "status" => Ok("status sent".into()),
                _ => Err(format!("this core doesn't know \"{action}\"")),
            }
        };
        eprintln!(
            "command {action}: {}",
            match &result {
                Ok(m) => m.clone(),
                Err(e) => format!("failed: {e}"),
            }
        );
        cmd["done"] = json!(core.link.server_now());
        cmd["ok"] = json!(result.is_ok());
        cmd["message"] = json!(match result {
            Ok(m) | Err(m) => m,
        });
        if let Err(e) = core.link.put_record("cmd", &key, cmd) {
            eprintln!("command {action}: couldn't write the result: {e}");
        }
        core.status_now
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
mod list_tests {
    use super::*;
    use std::io::Read;

    /// One list served to: an old client, one that takes gzip, one that already holds it, one that holds another.
    #[test]
    fn a_list_travels_gzipped_and_only_when_it_changed() {
        let path = std::env::temp_dir().join(format!("jasktv-list-{}.json", std::process::id()));
        let list = r#"{"name":"US| A CHANNEL","stream_id":1},"#.repeat(20_000);
        std::fs::write(&path, &list).unwrap();
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", server.server_addr().to_ip().unwrap());
        let served = path.clone();
        let serving = std::thread::spawn(move || {
            for _ in 0..4 {
                let request = server.recv().unwrap();
                let file = std::fs::File::open(&served).unwrap();
                let kind = header("Content-Type", "application/json");
                respond_list(request, file, Some(list.len()), Some("abc123"), vec![kind]).unwrap();
            }
            list
        });
        let ask = |headers: &[(&str, &str)]| {
            let r = headers.iter().fold(ureq::get(&base), |r, (k, v)| r.set(k, v)).call().unwrap();
            let (status, gzipped) = (r.status(), r.header("Content-Encoding") == Some("gzip"));
            assert_eq!(r.header("ETag"), Some("W/\"abc123\""));
            let mut body = Vec::new();
            r.into_reader().read_to_end(&mut body).unwrap();
            (status, gzipped, body)
        };
        let plain = ask(&[]);
        let small = ask(&[("Accept-Encoding", "gzip")]);
        let same = ask(&[("Accept-Encoding", "gzip"), ("If-None-Match", "\"abc123\"")]);
        let other = ask(&[("If-None-Match", "\"def456\"")]);
        let list = serving.join().unwrap().into_bytes();
        assert_eq!((plain.0, plain.1), (200, false));
        assert!(plain.2 == list, "an old client gets the file as it is");
        assert_eq!((small.0, small.1), (200, true));
        assert!(small.2.len() * 5 < list.len());
        let mut unpacked = Vec::new();
        flate2::read::GzDecoder::new(&small.2[..]).read_to_end(&mut unpacked).unwrap();
        assert!(unpacked == list, "the same list after unpacking");
        assert_eq!((same.0, same.2.len()), (304, 0));
        assert_eq!(other.0, 200);
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod room_route_tests {
    use super::*;
    use std::path::Path;

    /// Serialises the route tests: the room session and cleanup are process-wide.
    static ROUTE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A core over `dir` with nothing in it: no playlists, no library, no account.
    fn test_core(dir: &Path) -> Arc<Core> {
        let link = crate::link::Link::load(dir.join("jasktv-core-state.json"), "", 7000, "full", vec![]);
        test_core_with_link(dir, link)
    }

    fn test_core_with_link(dir: &Path, link: Arc<crate::link::Link>) -> Arc<Core> {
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
            library: None, media: None, api: crate::api::Api::new(dir.join("cache/api")),
        })
    }

    /// A core signed in to `account_server` on disk, for routes that call the account's room API.
    fn signed_in_core(dir: &Path, account_server: &str) -> Arc<Core> {
        let state = serde_json::json!({
            "access_secret": "test-secret",
            "server": account_server,
            "token": "jt1.test",
            "device_id": "device-1",
            "email": "a@example.invalid",
            "account_key": jasktv_engine::crypto::key_to_text(&[7u8; 32]),
            "record_rev": 0,
            "tag": "tagtag12"
        });
        std::fs::write(dir.join("jasktv-core-state.json"), state.to_string()).unwrap();
        let link = crate::link::Link::load(dir.join("jasktv-core-state.json"), account_server, 7000, "full", vec![]);
        test_core_with_link(dir, link)
    }

    /// Reads one HTTP request from `stream` until `needle` appears, with a short bound.
    fn read_request(stream: &mut std::net::TcpStream, needle: &str) -> String {
        use std::io::Read;
        stream.set_read_timeout(Some(Duration::from_millis(100))).ok();
        let mut data = Vec::new();
        let mut buf = [0u8; 1024];
        let start = std::time::Instant::now();
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    data.extend_from_slice(&buf[..n]);
                    if String::from_utf8_lossy(&data).contains(needle) || start.elapsed() > Duration::from_secs(2) { break; }
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    if start.elapsed() > Duration::from_secs(2) { break; }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&data).to_string()
    }

    /// One GET from a second device, answered by this core as an embedded core would answer its app.
    fn ask(core: Arc<Core>, path: &str, origin: Option<&str>) -> (u16, Value) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let served = std::thread::spawn(move || {
            let request = server.recv().unwrap();
            core.handle(request, false);
        });
        let url = format!("http://{addr}{path}");
        let mut request = ureq::get(&url);
        if let Some(origin) = origin { request = request.set("Origin", origin); }
        let answer = match request.call() {
            Ok(r) => (r.status(), r.into_json::<Value>().unwrap_or(Value::Null)),
            Err(ureq::Error::Status(code, r)) => (code, r.into_json::<Value>().unwrap_or(Value::Null)),
            Err(_) => (0, Value::Null),
        };
        served.join().unwrap();
        answer
    }

    /// `/api/room` is the native app's alone: another client gets nothing, a web page is refused, and a read
    /// answers the off snapshot without making a room or starting an endpoint.
    #[test]
    fn the_room_api_answers_only_the_native_app_and_a_read_starts_no_room() {
        let _guard = ROUTE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("jasktv-room-route-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = test_core(&dir);
        let secret = core.link.access_secret();
        let room = format!("/s/{secret}/api/room");
        assert_eq!(ask(core.clone(), &room, None).0, 404, "a standalone server has no room API");
        core.link.set_in_app("launch".into());
        assert_eq!(ask(core.clone(), &room, Some("https://example.test")).0, 403, "a web page is refused");
        let (code, v) = ask(core.clone(), &room, None);
        assert_eq!((code, v["open"].as_bool(), v["state"].as_str()), (200, Some(false), Some("off")));
        assert_eq!(ask(core.clone(), &format!("{room}/leave"), None).0, 404, "reading never made a room to leave");
        let (code, long) = ask(core.clone(), &format!("{room}?since=0"), None);
        assert_eq!((code, long["open"].as_bool(), long["state"].as_str()), (200, Some(false), Some("off")), "the long poll answers at once when no room exists");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A host process killed before its leave reached the account server leaves its room code on disk. The live loop's
    /// first signed-in startup retries it with the core it was given, before any room frame arrives, and forgets the code
    /// once the account server deletes it; the websocket dial is refused so one round of the loop suffices.
    #[test]
    fn the_live_startup_retries_a_leftover_room_cleanup_before_any_room_frame() {
        use std::io::{Read as _, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        let _guard = ROUTE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("jasktv-room-cleanup-start-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let server_url = format!("http://{}", listener.local_addr().unwrap());
        let core = signed_in_core(&dir, &server_url);
        let pending_path = dir.join("room-cleanup.json");
        std::fs::write(&pending_path, r#"["RMTEST23"]"#).unwrap();
        let deleted = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let (deleted2, stop2, seen2) = (deleted.clone(), stop.clone(), seen.clone());
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !stop2.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut request = read_request(&mut stream, "\r\n\r\n");
                        if request.starts_with("DELETE /v1/rooms ") {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                            let body_deadline = std::time::Instant::now() + Duration::from_secs(1);
                            while !request.contains("RMTEST23") && std::time::Instant::now() < body_deadline {
                                let mut buf = [0u8; 512];
                                match stream.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => request.push_str(&String::from_utf8_lossy(&buf[..n])),
                                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                                    Err(_) => break,
                                }
                            }
                            *seen2.lock().unwrap() = request;
                            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
                            let _ = stream.flush();
                            deleted2.store(true, Ordering::SeqCst);
                        } else {
                            // Refuse the websocket dial: the startup retry must happen before it, with no room frame.
                            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            let _ = stream.flush();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
            deleted2.load(Ordering::SeqCst)
        });
        crate::live(core.clone(), &pending_path, Some(1));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !deleted.load(Ordering::SeqCst) && std::time::Instant::now() < deadline { std::thread::sleep(Duration::from_millis(5)); }
        while pending_path.exists() && std::time::Instant::now() < deadline { std::thread::sleep(Duration::from_millis(5)); }
        stop.store(true, Ordering::SeqCst);
        let answered = server.join().unwrap();
        let request = seen.lock().unwrap().clone();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!pending_path.exists(), "the retried cleanup is forgotten");
        assert!(answered, "the fake account server got the DELETE");
        assert!(request.starts_with("DELETE /v1/rooms ") && request.contains("RMTEST23"), "the persisted code was sent: {request:?}");
    }

    /// A host leaving while the account server is slow answers within the wait the caller promised, leaving the code
    /// pending rather than making the app wait past its quit bound.
    #[test]
    fn leaving_a_room_fits_inside_the_wait_the_caller_asked_for() {
        use std::io::Write;
        let _guard = ROUTE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("jasktv-room-leave-wait-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let server_url = format!("http://{}", listener.local_addr().unwrap());
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let seen2 = seen.clone();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        *seen2.lock().unwrap() = read_request(&mut stream, "WAIT2345");
                        // Keep the DELETE unanswered until the test has its bounded answer or three seconds pass.
                        let _ = release_rx.recv_timeout(Duration::from_secs(3));
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
                        let _ = stream.flush();
                        return;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        let core = signed_in_core(&dir, &server_url);
        let pending_path = dir.join("room-cleanup.json");
        crate::rooms::net::install_host_for_test("WAIT2345");
        let mut query = std::collections::HashMap::new();
        query.insert("wait_ms".to_string(), "400".to_string());
        let started = std::time::Instant::now();
        let (status, body) = crate::rooms::net::with_cleanup_path_for_test(&pending_path, || {
            crate::rooms::net::handle(&core, &["leave"], &query, None)
        });
        let elapsed = started.elapsed();
        let _ = release_tx.send(());
        let _ = server.join();
        let request = seen.lock().unwrap().clone();
        let pending: Vec<String> = std::fs::read(&pending_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((status, body["ok"].as_bool()), (200, Some(true)));
        assert!(elapsed < Duration::from_millis(1500), "the leave answered within its wait, took {elapsed:?}");
        assert!(request.starts_with("DELETE /v1/rooms ") && request.contains("WAIT2345"), "the account server was asked to delete: {request:?}");
        assert!(pending.iter().any(|c| c == "WAIT2345"), "the unfinished delete stays pending for the next retry: {pending:?}");
    }
}
