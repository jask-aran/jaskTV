//! jasktv-core: jaskTV's home server.
//!
//! It joins your jaskTV account the way a TV does (your phone approves it) and keeps a record there, so every
//! signed-in device finds it without typing an address. Today it finds copies of films and episodes through
//! Prowlarr and streams them through TorrServer; matching and caching for every device come next.
//!
//! Everything except the setup page (`/`) and `/health` needs core's access secret: as a path prefix
//! (`/s/<secret>/…`, which Stremio and players can use) or an `Authorization: Bearer <secret>` header.
//! A small threaded server, no async runtime. Builds for Linux and Windows (build.sh).

mod deltas;
mod images;
mod library;
mod media;
mod update;
mod lanpeer;
mod link;
mod matcher;
mod peers;
mod provider;
mod search;
mod services;
mod shared;
mod guides;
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
    /// The jaskTV account server, to sign core in to your account. Blank: core runs on its own.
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

pub fn base_dir() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_else(|| ".".into())
}

fn load_config(arg: Option<String>) -> Config {
    let path = arg.map(std::path::PathBuf::from).unwrap_or_else(|| base_dir().join("jasktv-core.json"));
    let mut c: Config = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| fail(&format!("config {}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(e) => fail(&format!("config {}: {e}", path.display())),
    };
    let env = |name: &str, into: &mut String| {
        if let Ok(v) = std::env::var(name) { if !v.trim().is_empty() { *into = v.trim().to_string(); } }
    };
    env("JASKTV_LISTEN", &mut c.listen);
    env("JASKTV_ACCOUNT_SERVER", &mut c.account_server);
    env("JASKTV_PROWLARR_URL", &mut c.prowlarr_url);
    env("JASKTV_PROWLARR_KEY", &mut c.prowlarr_key);
    env("JASKTV_TORRSERVER_URL", &mut c.torrserver_url);
    env("JASKTV_TORRSERVER_PUBLIC_URL", &mut c.torrserver_public_url);
    if c.listen.is_empty() { c.listen = "0.0.0.0:7000".into(); }
    // One kind of server: an old "helper" config is read as a full one.
    c.role = "full".into();
    if c.advertise.is_empty() {
        if let Some((host, _)) = c.listen.rsplit_once(':') {
            let host = host.trim_matches(|ch| ch == '[' || ch == ']');
            if host != "0.0.0.0" && host != "::" && !host.is_empty() { c.advertise.push(host.to_string()); }
        }
    }
    if c.torrserver_url.is_empty() { c.torrserver_url = "http://127.0.0.1:8090".into(); }
    if c.max_results == 0 { c.max_results = 30; }
    if c.torrent_cache_gb <= 0.0 { c.torrent_cache_gb = 10.0; }
    if c.image_cache_gb <= 0.0 { c.image_cache_gb = 2.0; }
    for url in [&mut c.account_server, &mut c.prowlarr_url, &mut c.torrserver_url, &mut c.torrserver_public_url] {
        while url.ends_with('/') { url.pop(); }
    }
    c
}

fn fail(message: &str) -> ! {
    eprintln!("jasktv-core: {message}");
    std::process::exit(1)
}

struct Core { account_panel: String, shared: Arc<shared::Shared>, guides: Arc<guides::Guides>, status_now: std::sync::atomic::AtomicBool, search: Search, link: Arc<Link>, provider: Arc<provider::Provider>, matcher: Arc<matcher::Matcher>, services: Arc<services::Services>, lan: Arc<lanpeer::LanPeer>, images: Arc<images::Images>, meta: meta::Meta, library: Option<Arc<library::Library>>, media: Option<Arc<media::Media>> }

/// Windows hands a program's open handles to the programs it starts. Core's output is usually core.log, and services
/// started with it kept the file open after core stopped, so the next core couldn't write it and failed to start.
#[cfg(windows)]
fn keep_output_to_core() {
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut core::ffi::c_void;
        fn SetHandleInformation(handle: *mut core::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    for which in [-11i32 as u32, -12i32 as u32] { // standard output, standard error
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0); }
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") { println!("{}", env!("CARGO_PKG_VERSION")); return; }
    // `jasktv-core media-guess <folder> <movies|shows>`: what the library would make of each file's name.
    { let a: Vec<String> = std::env::args().collect();
      if a.get(1).map(String::as_str) == Some("media-guess") {
        let root = std::path::PathBuf::from(&a[2]);
        let mut out = Vec::new(); media::walk_pub(&root, &mut out);
        for (p, _) in out { let g = media::guess(&p, &root, a.get(3).map(String::as_str) == Some("shows"));
            println!("{:<40} {:?} S{:?}E{:?}  <- {}", g.0, g.1, g.2, g.3, p.strip_prefix(&root).unwrap_or(&p).display()); }
        return; } }
    #[cfg(windows)]
    keep_output_to_core();
    let mut args = std::env::args().skip(1).peekable();
    let command = match args.peek().map(String::as_str) { Some("login" | "logout" | "new-secret" | "secret" | "compare-matches" | "copy-from" | "peers" | "setup" | "update-services" | "install-service") => args.next(), _ => None };
    let cfg = load_config(if matches!(command.as_deref(), Some("compare-matches" | "copy-from" | "peers")) { None } else { args.next() });
    let port: u16 = cfg.listen.rsplit_once(':').and_then(|(_, p)| p.parse().ok()).unwrap_or(7000);
    if matches!(command.as_deref(), Some("setup" | "update-services")) {
        let update = command.as_deref() == Some("update-services");
        let names = if cfg.services.is_empty() { vec!["torrserver".to_string(), "prowlarr".to_string()] } else { cfg.services.clone() };
        if !update { write_config_services(&names); }
        let services = services::Services::new(base_dir().join("services"), &names, 0);
        if let Err(e) = services.install(update) { fail(&e); }
        eprintln!("\nDone. Start core (or restart it) and it runs {}.", names.join(" and "));
        eprintln!("Then add your indexers in Prowlarr: http://<this machine>:{}/ (Indexers → Add).", services::PROWLARR_PORT);
        eprintln!("To start core with this machine: jasktv-core install-service");
        return;
    }
    if command.as_deref() == Some("install-service") { install_service(&cfg.role); return; }
    if let Some(command) = command {
        let link = Link::load(base_dir().join("jasktv-core-state.json"), &cfg.account_server, port, &cfg.role, cfg.advertise.clone());
        if command == "peers" {
            match peers::browse(std::time::Duration::from_secs(6)) {
                Ok(list) => for p in list { println!("{} {}", p.device, p.addr) },
                Err(e) => fail(&e),
            }
            return;
        }
        if command == "copy-from" {
            let addr = args.next().and_then(|a| a.parse().ok()).unwrap_or_else(|| fail("usage: copy-from <ip:port>"));
            let link_ = link.clone();
            let provider = provider::Provider::new(base_dir().join("cache").join("provider"), link.clone(), true);
            let m = matcher::Matcher::new(base_dir().join("cache").join("core.db"), link.clone(), provider, false).unwrap_or_else(|e| fail(&e));
            link_.catch_up_now();
            for source in m_sources(&link_) {
                match link_.copy_from(None, addr, &source, |chunk| m.import_chunk(&source, chunk, false)) {
                    Ok((found, added)) => eprintln!("jasktv-core: {source:.8}…: {} {added} new rows", if found { "copied," } else { "that device doesn't have it;" }),
                    Err(e) => eprintln!("jasktv-core: {e}"),
                }
            }
            return;
        }
        if command == "compare-matches" { compare_matches(link, args.collect()); return; }
        if command == "secret" { println!("{}", link.access_secret()); return; }
        if command == "new-secret" { link.new_secret(); eprintln!("jasktv-core: new access secret saved; restart core so devices get it"); return; }
        let result = if command == "login" {
            // Email, then password, one per line on standard input (typed, or piped from a file).
            eprint!("Email and password for your jaskTV account, one per line:\n");
            let mut lines = std::io::stdin().lines().map_while(Result::ok);
            let email = lines.next().unwrap_or_default();
            let password = lines.next().unwrap_or_default();
            if email.trim().is_empty() || password.is_empty() { fail("no email or password given"); }
            link.login(email.trim(), &password).map(|email| format!("signed in as {email}; core's record is in your account"))
        } else {
            link.logout().map(|_| "signed out; core has left your account".to_string())
        };
        match result { Ok(m) => { eprintln!("jasktv-core: {m}"); return; } Err(e) => fail(&e) }
    }
    let server = Arc::new(Server::http(&cfg.listen).unwrap_or_else(|e| fail(&format!("listen on {}: {e}", cfg.listen))));
    let link = Link::load(base_dir().join("jasktv-core-state.json"), &cfg.account_server, port, &cfg.role, cfg.advertise.clone());
    link.set_public_url(cfg.public_url.trim_end_matches('/'));
    eprintln!("jasktv-core {} listening on {}", env!("CARGO_PKG_VERSION"), cfg.listen);
    eprintln!("  setup page: http://<this machine>:{port}/");
    eprintln!("  access secret: `jasktv-core secret` prints it (for Stremio: http://<this machine>:{port}/s/<secret>/manifest.json)");
    if cfg.role == "full" && (cfg.prowlarr_url.is_empty() || cfg.prowlarr_key.is_empty()) && !cfg.services.iter().any(|s| s == "prowlarr") {
        eprintln!("  Prowlarr isn't set (run `jasktv-core setup`, or set prowlarr_url and prowlarr_key): searches will find nothing");
    }
    if cfg.account_server.is_empty() { eprintln!("  account_server isn't set: core won't join your jaskTV account"); }
    {
        let link = link.clone();
        std::thread::spawn(move || link.run());
    }
    let provider = provider::Provider::new(base_dir().join("cache").join("provider"), link.clone(), cfg.role == "full");
    if !cfg.account_server.is_empty() {
        let p = provider.clone();
        std::thread::spawn(move || p.run());
        let p = provider.clone();
        std::thread::spawn(move || p.run_slots());
    }
    let matcher = matcher::Matcher::new(base_dir().join("cache").join("core.db"), link.clone(), provider.clone(), cfg.role == "full")
        .unwrap_or_else(|e| fail(&format!("can't open its database: {e}")));
    let shared = shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), base_dir().join("cache"));
    let guides = guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), base_dir().join("cache").join("guides"));
    if !cfg.account_server.is_empty() { let g = guides.clone(); std::thread::spawn(move || g.run()); }
    if !cfg.account_server.is_empty() {
        let matcher = matcher.clone();
        std::thread::spawn(move || matcher.run());
        // Who builds the account's match table, its snapshots, and copying it when another core builds.
        let shared = shared.clone();
        std::thread::spawn(move || shared.run());
    }
    let lan = lanpeer::LanPeer::new(link.clone(), matcher.clone());
    // A helper isn't on the home network: no announcing, no device links.
    if !cfg.account_server.is_empty() && cfg.role == "full" {
        let lan = lan.clone();
        std::thread::spawn(move || lan.run());
    }
    let services = Arc::new(services::Services::new(base_dir().join("services"), &cfg.services, (cfg.torrent_cache_gb * 1e9) as u64));
    let images = Arc::new(images::Images::new(base_dir().join("cache").join("images"), (cfg.image_cache_gb * 1e9) as u64));
    {
        let services = services.clone();
        std::thread::spawn(move || services.run());
    }
    let library = Some(Arc::new(library::Library::new(
        if cfg.library_dir.is_empty() { base_dir().join("library") } else { cfg.library_dir.clone().into() })));
    if let Some(l) = &library { eprintln!("  library: {}", l.dir().display()); }
    let media = library.as_ref().map(|l| Arc::new(media::Media::new(l.dir())));
    let account_panel = if cfg.account_server.is_empty() { String::new() } else { format!("{}/panel/", cfg.account_server.trim_end_matches('/')) };
    let core = Arc::new(Core { account_panel, shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search: Search::new(cfg, services.clone()), link, provider, matcher, services, lan, images, meta: meta::Meta::new(base_dir().join("cache").join("meta")), library, media });
    if let Some(l) = core.library.clone() { std::thread::spawn(move || l.run()); }
    // Your own media: scanned at start and every half hour (new files appear on their own).
    { let core = core.clone(); std::thread::spawn(move || loop { core.scan_media(); std::thread::sleep(Duration::from_secs(1800)); }); }
    // Core's status as an account record ("cst", under core's id), for the control panel: it reads it even when core
    // is off or out of reach (showing when it was last seen). Written when something changed (at most every 2 minutes)
    // and at least every 15 minutes.
    {
        let core = core.clone();
        std::thread::spawn(move || {
            let (mut last, mut written) = (Value::Null, std::time::Instant::now() - Duration::from_secs(3600));
            loop {
                let mut status = core.health(true);
                if let Some(o) = status.as_object_mut() { o.remove("account"); o.remove("core"); }
                status["indexers"] = Value::Array(core.services.prowlarr_indexers());
                let since = written.elapsed();
                let forced = core.status_now.swap(false, std::sync::atomic::Ordering::SeqCst);
                if (status != last && (forced || since >= Duration::from_secs(120))) || since >= Duration::from_secs(900) {
                    let mut out = status.clone();
                    out["at"] = json!(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0));
                    match core.link.put_own("cst", out) {
                        Ok(()) => { last = status; written = std::time::Instant::now(); }
                        Err(e) if e != "not signed in" => eprintln!("jasktv-core: couldn't publish status: {e}"),
                        Err(_) => {}
                    }
                }
                // A minute between looks, or sooner when a command asks for fresh status.
                for _ in 0..30 { if core.status_now.load(std::sync::atomic::Ordering::SeqCst) { break; } std::thread::sleep(Duration::from_secs(2)); }
            }
        });
    }
    // Commands from the control panel arrive as records; the live connection wakes core when any record changes.
    { let core = core.clone(); std::thread::spawn(move || live(core)); }
    // A handful of threads: searches wait on Prowlarr and play waits on TorrServer, so a slow one mustn't block others.
    let workers: Vec<_> = (0..8).map(|_| {
        let (server, core) = (server.clone(), core.clone());
        std::thread::spawn(move || loop {
            match server.recv() {
                Ok(request) => core.handle(request),
                Err(e) => eprintln!("jasktv-core: {e}"),
            }
        })
    }).collect();
    for w in workers { let _ = w.join(); }
}

type Reply = Response<std::io::Cursor<Vec<u8>>>;

impl Core {
    fn handle(&self, mut request: Request) {
        let (raw_path, query) = match request.url().split_once('?') {
            Some((p, q)) => (decode(p), parse_query(q)),
            None => (decode(request.url()), HashMap::new()),
        };
        let host = request.headers().iter().find(|h| h.field.equiv("Host")).map(|h| h.value.as_str().to_string())
            .unwrap_or_else(|| "localhost:7000".into());
        let secret = self.link.access_secret();
        // The secret as a path prefix (for players and Stremio) or a Bearer header (for jaskTV).
        let prefix = format!("/s/{secret}");
        let (path, authorised) = match raw_path.strip_prefix(&prefix) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => (rest.to_string(), true),
            _ => {
                let bearer = request.headers().iter().find(|h| h.field.equiv("Authorization"))
                    .map(|h| h.value.as_str() == format!("Bearer {secret}")).unwrap_or(false);
                (raw_path.clone(), bearer)
            }
        };
        let base = format!("http://{host}{prefix}");
        // The server's own page also opens without the secret from this machine (the tray's "Open").
        let local = request.remote_addr().is_some_and(|a| a.ip().is_loopback());
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let response = match (parts.as_slice(), authorised) {
            // The server's address is its dashboard (on this machine, or with the secret); elsewhere, sign-in and status.
            ([""], _) if authorised || local => html(self.shell("overview", query.get("note").map(String::as_str).unwrap_or(""), &self.overview_page())),
            ([""], _) => html(self.setup_page()),
            (["health"], _) => json_response(self.health(authorised)),
            (["admin", rest @ ..], _) if authorised || local => {
                let rest: Vec<&str> = rest.to_vec();
                if *request.method() == tiny_http::Method::Post {
                    let mut body = String::new();
                    let _ = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 64 * 1024), &mut body);
                    let form: HashMap<String, String> = parse_query(&body);
                    let note = if rest.as_slice() == ["update"] {
                        // Answer first, then restart: the page reloads itself once the new build is up.
                        match update::staged_version() {
                            Some(v) => {
                                let services = self.services.clone();
                                std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(800)); let e = update::apply(|| services.stop_all()); eprintln!("update: {e}"); });
                                format!("Updating to {v}; the server is back in about 10 seconds")
                            }
                            None => "No working update is staged".into(),
                        }
                    } else { self.admin_action(&rest, &form) };
                    let page = form.get("back").map(String::as_str).filter(|b| ["library", "downloads", "services"].contains(b)).map(|b| format!("/{b}")).unwrap_or_default();
                    let back = format!("{}admin{page}?note={}", if path == raw_path { "/".to_string() } else { format!("{prefix}/") }, search::enc(&note));
                    Response::from_string("").with_status_code(303).with_header(header("Location", &back))
                } else {
                    let note = query.get("note").map(String::as_str).unwrap_or("");
                    match (rest.as_slice(), &self.media) {
                        (["library.json"], Some(m)) => {
                            let _ = request.respond(json_response(json!({ "files": m.list_full(), "folders": m.folders(), "status": m.status() })));
                            return;
                        }
                        (["search"], _) => {
                            // TMDB candidates for identifying a title by hand: id, title, year, poster.
                            let kind = if query.get("kind").map(String::as_str) == Some("tv") { "tv" } else { "movie" };
                            let q = format!("query={}", search::enc(query.get("q").map(String::as_str).unwrap_or("")));
                            let found: Value = self.meta.tmdb(&format!("search/{kind}"), &q, &self.tmdb_key()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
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
                        _ => self.shell("overview", note, &self.overview_page()),
                    })
                }
            }
            (_, false) => Response::from_string("jasktv-core: this needs core's access secret (see the setup page)").with_status_code(401),
            // A playlist's cached list (films, series, their categories), byte for byte as the provider sent it.
            // What was removed from a list since ?since= (ids), for a device applying changes.
            (["xtream", source, action, "removed"], true) => {
                let since: i64 = query.get("since").and_then(|s| s.parse().ok()).unwrap_or(0);
                match self.provider.deltas.as_ref().and_then(|d| d.since(source, action, since)).filter(|_| self.provider.file(source, action).is_some()) {
                    Some((_, removed, _)) => json_response(serde_json::from_str(&removed).unwrap_or(Value::Null)),
                    None => Response::from_string("no changes kept").with_status_code(404),
                }
            }
            // Only the entries that changed since ?since=, when core has tracked the list since then.
            (["xtream", source, action], true) if query.get("since").is_some_and(|s| s != "0") && self.provider.file(source, action).is_some()
                && self.provider.deltas.as_ref().and_then(|d| d.since(source, action, query["since"].parse().unwrap_or(0))).is_some() => {
                let (changed, _, now) = self.provider.deltas.as_ref().unwrap().since(source, action, query["since"].parse().unwrap_or(0)).unwrap();
                eprintln!("served {action} changes to {}", request.remote_addr().map(|a| a.ip().to_string()).unwrap_or_default());
                let _ = request.respond(Response::from_string(changed).with_header(header("Content-Type", "application/json; charset=utf-8"))
                    .with_header(header("X-Core-Delta", "1")).with_header(header("X-Core-Now", &now.to_string()))
                    .with_header(header("Access-Control-Allow-Origin", "*")));
                return;
            }
            (["xtream", source, action], true) => match self.provider.file(source, action).and_then(|p| std::fs::File::open(p).ok()) {
                Some(file) => {
                    eprintln!("served {action} to {}", request.remote_addr().map(|a| a.ip().to_string()).unwrap_or_default());
                    let kind = if *action == provider::GUIDE { "application/xml" } else { "application/json; charset=utf-8" };
                    let mut reply = Response::from_file(file).with_header(header("Content-Type", kind));
                    // The whole list: the time to ask for changes from next.
                    if let Some(t) = self.provider.deltas.as_ref().and_then(|d| d.indexed(source, action)) { reply = reply.with_header(header("X-Core-Now", &t.to_string())); }
                    let _ = request.respond(reply);
                    return;
                }
                None => Response::from_string("not cached").with_status_code(404),
            },
            // The network's guide for a playlist (see guides.rs): gzip XMLTV.
            (["guide", source], true) => match self.guides.file(source).and_then(|p| std::fs::File::open(p).ok()) {
                Some(f) => { let _ = request.respond(Response::from_file(f).with_header(header("Content-Type", "application/gzip"))); return; }
                None => json_response(json!({ "error": "no guide for this playlist yet" })).with_status_code(404),
            },
            // TMDB matches for a playlist and every TMDB title, as the app's bulk chunks (one JSON object a line).
            (["catalogue", source, "tmdb"], true) if source.len() == 64 => {
                let since: i64 = query.get("since").and_then(|s| s.parse().ok()).unwrap_or(0);
                let path = base_dir().join("cache").join(format!("tmdb-{source}-{}.ndjson", std::process::id() as u64 * 1000 + rand_suffix()));
                let mut out = std::io::BufWriter::new(match std::fs::File::create(&path) { Ok(f) => f, Err(e) => { eprintln!("export: {e}"); return; } });
                self.matcher.export(source, since, |chunk| serde_json::to_writer(&mut out, chunk).is_ok() && std::io::Write::write_all(&mut out, b"\n").is_ok());
                drop(out);
                eprintln!("served TMDB matches to {}", request.remote_addr().map(|a| a.ip().to_string()).unwrap_or_default());
                let file = std::fs::File::open(&path);
                // The open handle keeps the data readable; the name can go now (Windows: after the reply).
                #[cfg(unix)] let _ = std::fs::remove_file(&path);
                match file {
                    Ok(f) => { let _ = request.respond(Response::from_file(f).with_header(header("Content-Type", "application/x-ndjson"))); }
                    Err(_) => { let _ = request.respond(Response::from_string("export failed").with_status_code(500)); }
                }
                #[cfg(not(unix))] let _ = std::fs::remove_file(&path);
                return;
            }
            // Title details (TMDB) and review scores (OMDb), fetched once with the account's keys and kept for every device.
            (["meta", "tmdb", ..], true) => {
                let raw = request.url().split_once('?').map(|(_, q)| q.to_string()).unwrap_or_default();
                let key = self.link.synced(|s| s.settings.get("tmdbKey").and_then(Value::as_str).unwrap_or("").trim().to_string());
                match self.meta.tmdb(path.trim_start_matches('/').trim_start_matches("meta/tmdb/"), &raw, &key) {
                    Some(body) => Response::from_data(body).with_header(header("Content-Type", "application/json")),
                    None => Response::from_string("not available").with_status_code(404),
                }
            }
            (["meta", "omdb"], true) => {
                let key = self.link.synced(|s| s.settings.get("omdbKey").and_then(Value::as_str).unwrap_or("").trim().to_string());
                match query.get("i").and_then(|i| self.meta.omdb(i, &key)) {
                    Some(body) => Response::from_data(body).with_header(header("Content-Type", "application/json")),
                    None => Response::from_string("not available").with_status_code(404),
                }
            }
            // A TMDB poster or backdrop, from core's cache.
            (["img", ..], true) => match self.images.get(path.trim_start_matches('/').trim_start_matches("img/")) {
                Some((file, kind)) => match std::fs::File::open(file) {
                    Ok(f) => {
                        let _ = request.respond(Response::from_file(f).with_header(header("Content-Type", kind))
                            .with_header(header("Cache-Control", "max-age=2592000")));
                        return;
                    }
                    Err(_) => Response::from_string("not found").with_status_code(404),
                },
                None => Response::from_string("not found").with_status_code(404),
            },
            // A helper doesn't stream: no torrent search, play or Stremio add-on.
            // The tray's actions on this machine (its menu): the same as the control panel's commands.
            (["action", "refresh-lists"], true) => { self.provider.refresh_now(); self.status_now.store(true, std::sync::atomic::Ordering::SeqCst); json_response(json!({ "ok": true, "message": "refreshing every list now" })) }
            (["action", "restart", name], true) => match services::Kind::from_name(name).ok_or_else(|| "unknown service".to_string()).and_then(|k| self.services.restart(k)) {
                Ok(m) => json_response(json!({ "ok": true, "message": m })),
                Err(e) => json_response(json!({ "ok": false, "message": e })),
            },
            // The home library: what core has stored, copies to fetch, and the files themselves (with seeking).
            (["library"], true) => match &self.library {
                Some(l) if *request.method() == tiny_http::Method::Post => {
                    let mut body = String::new();
                    let _ = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 64 * 1024), &mut body);
                    match serde_json::from_str::<Value>(&body).map_err(|e| e.to_string()).and_then(|b| l.add(&b)) {
                        Ok(id) => json_response(json!({ "ok": true, "id": id })),
                        Err(e) => json_response(json!({ "ok": false, "message": e })).with_status_code(400),
                    }
                }
                Some(l) => json_response(l.list()),
                None => Response::from_string("this core has no library").with_status_code(404),
            },
            (["library", id, "remove"], true) => match &self.library {
                Some(l) if l.remove(id) => json_response(json!({ "ok": true })),
                _ => Response::from_string("not found").with_status_code(404),
            },
            (["library", id, _name], true) => match self.library.as_ref().and_then(|l| l.file(id)) {
                Some((file, _)) => { library::serve(request, &file); return; }
                None => Response::from_string("not found").with_status_code(404),
            },
            // Your own media, for devices: every file with its match, and each file (with seeking).
            (["media"], true) => match &self.media { Some(m) => json_response(m.list()), None => Response::from_string("no media").with_status_code(404) },
            (["media", id, _name], true) => match self.media.as_ref().and_then(|m| m.file(id)) {
                Some(file) => { library::serve(request, &file); return; }
                None => Response::from_string("not found").with_status_code(404),
            },
            (["manifest.json"], true) => json_response(self.search.manifest()),
            (["stream", kind, id], true) => json_response(self.search.streams(kind, id, &base)),
            (["play", _], true) => match self.search.play(&query, &host) {
                Ok(target) => Response::from_string("").with_status_code(302).with_header(header("Location", &target)),
                Err((code, message)) => { eprintln!("play: {message}"); Response::from_string(message).with_status_code(code) }
            },
            _ => Response::from_string("not found").with_status_code(404),
        };
        let _ = request.respond(response.with_header(header("Access-Control-Allow-Origin", "*")));
    }

    /// Whether core is up, signed in, and can reach Prowlarr and TorrServer. Details only with the secret.
    fn health(&self, authorised: bool) -> Value {
        let account = match self.link.status() {
            Status::SignedIn { .. } => "signed_in",
            Status::Pairing { .. } | Status::Waiting(_) => "signing_in",
            Status::Standalone => "standalone",
        };
        if !authorised { return json!({ "core": true, "version": env!("CARGO_PKG_VERSION"), "account": account }); }
        let (prowlarr, torrserver) = self.search.health();
        let (playlists, tmdb_key) = self.link.synced(|s| (s.playlists.len(),
            s.settings.get("tmdbKey").and_then(Value::as_str).is_some_and(|k| !k.is_empty())));
        json!({ "core": true, "version": env!("CARGO_PKG_VERSION"), "account": account,
            "synced": { "playlists": playlists, "tmdbKey": tmdb_key }, "provider": self.provider.status(),
            "prowlarr": prowlarr, "torrserver": torrserver, "matching": self.matcher.status(), "shared": self.shared.status(), "services": self.services.status(), "lan_linked": self.lan.linked(), "capabilities": link::capabilities("full"), "role": "full" })
    }

    fn tmdb_key(&self) -> String {
        self.link.synced(|s| s.settings.get("tmdbKey").and_then(Value::as_str).unwrap_or("").trim().to_string())
    }

    fn scan_media(&self) {
        let Some(m) = &self.media else { return };
        let key = self.tmdb_key();
        m.scan(&|path: &str, q: &str| self.meta.tmdb(path, q, &key).and_then(|b| serde_json::from_slice(&b).ok()));
    }

    /// A form on the server's page: add or remove a folder, scan, set or clear a match. Returns what to tell you.
    fn admin_action(&self, what: &[&str], form: &HashMap<String, String>) -> String {
        let get = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
        let Some(m) = &self.media else { return "This server has no library".into() };
        match what {
            ["folder"] => match m.add_folder(get("path"), get("kind")) {
                Ok(()) => { self.spawn_scan(); format!("Added {}; scanning", get("path")) }
                Err(e) => e,
            },
            ["folder", "remove"] => { m.remove_folder(get("path")); format!("Removed {} (its files are untouched)", get("path")) }
            ["scan"] => { self.spawn_scan(); "Scanning".into() }
            ["match"] => match get("tmdb").trim().trim_start_matches("https://www.themoviedb.org/").split(['/', '-']).filter(|p| !p.is_empty()).collect::<Vec<_>>().as_slice() {
                // A TMDB id, or a TMDB address ("movie/603-the-matrix", "tv/1396").
                [kind @ ("movie" | "tv"), id, ..] => id.parse().map_err(|_| "That isn't a TMDB id".to_string())
                    .and_then(|id| m.set_match(get("id"), kind, id, &|p, q| self.meta.tmdb(p, q, &self.tmdb_key()).and_then(|b| serde_json::from_slice(&b).ok())))
                    .unwrap_or_else(|e| e),
                [id] => id.parse().map_err(|_| "That isn't a TMDB id".to_string())
                    .and_then(|id| m.set_match(get("id"), if get("kind") == "episode" { "tv" } else { "movie" }, id, &|p, q| self.meta.tmdb(p, q, &self.tmdb_key()).and_then(|b| serde_json::from_slice(&b).ok())))
                    .unwrap_or_else(|e| e),
                _ => "Paste a TMDB id or its address".into(),
            },
            ["restart", name] => match services::Kind::from_name(name).ok_or_else(|| "unknown service".to_string()).and_then(|k| self.services.restart(k)) { Ok(m) | Err(m) => m },
            ["trackers"] => self.services.add_starter_trackers().unwrap_or_else(|e| e),
            ["refresh-lists"] => { self.provider.refresh_now(); "Refreshing every playlist now".into() }
            ["download", "remove"] => match &self.library { Some(l) if l.remove(get("id")) => "Removed".into(), _ => "Not found".into() },
            ["unmatch"] => { m.unmatch(get("id")); "Cleared; the next scan matches it again".into() }
            _ => "Unknown action".into(),
        }
    }

    fn spawn_scan(&self) {
        let (Some(m), key) = (self.media.clone(), self.tmdb_key()) else { return };
        std::thread::spawn(move || {
            let meta = meta::Meta::new(base_dir().join("cache").join("meta"));
            m.scan(&|p: &str, q: &str| meta.tmdb(p, q, &key).and_then(|b| serde_json::from_slice(&b).ok()));
        });
    }

    /// The server's own page for your media: folders (films or shows), scanning, and every title with its TMDB
    /// match; a wrong or missing match is fixed by pasting a TMDB id or address. Opens from this machine without
    /// the secret (the tray's "Open"), from elsewhere only with it.
    /// Your library, like Plex's: a poster grid of films and shows (unidentified ones flagged), each opening its
    /// details with its files and a TMDB search to identify it; folders and scanning above. Drawn in the browser
    /// from admin/library.json.
    fn admin_page(&self) -> String {
        let warn = if self.tmdb_key().is_empty() { "<p class=warn>No TMDB key yet: set one in jaskTV on any device (Settings → TMDB); it syncs here.</p>" } else { "" };
        format!("{warn}{}", include_str!("library_page.html"))
    }

    /// The server's pages share one frame: a header with the pages, and a note from the last action.
    fn shell(&self, page: &str, note: &str, body: &str) -> String {
        let nav: String = [("overview", "Overview", ""), ("library", "Library", "/library"), ("downloads", "Downloads", "/downloads"), ("services", "Services", "/services")]
            .iter().map(|(k, label, href)| format!("<a class=\"tab{}\" href=\"admin{href}\">{label}</a>", if *k == page { " on" } else { "" })).collect();
        let mut note = if note.is_empty() { String::new() } else { format!("<p class=note>{}</p>", escape(note)) };
        if note.contains("Updating to") { note += "<script>setTimeout(()=>location.replace('admin'),10000)</script>"; }
        format!("<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>\
            <title>jaskTV server</title><base href=\"{}\"><style>body{{font:15px/1.45 system-ui,sans-serif;max-width:920px;margin:28px auto;padding:0 16px;\
            background:#141413;color:#ecebe8}}h1{{font-size:20px;margin:0}}h2{{font-size:16px;margin-top:26px}}table{{border-collapse:collapse;width:100%}}\
            td{{padding:6px 8px;border-bottom:1px solid #2a2927;vertical-align:middle}}.titles img,.noimg{{width:40px;height:60px;border-radius:4px;object-fit:cover;background:#2a2927;display:block}}\
            .dim{{color:#a19d97;font-size:13px}}.warn{{color:#f0b37e}}.ok{{color:#9fd39f}}.note{{background:#26251f;padding:8px 12px;border-radius:8px}}a{{color:#a19d97}}\
            input,select,button{{font:inherit;background:#232220;color:#ecebe8;border:1px solid #3a3936;border-radius:8px;padding:5px 9px}}\
            button{{cursor:pointer}}button:hover{{background:#302f2c}}.row{{margin:10px 0;display:flex;gap:8px;align-items:center;flex-wrap:wrap}}.fix{{display:flex;gap:6px}}code{{color:#cfccc6}}\
            header{{display:flex;align-items:center;gap:18px;margin-bottom:14px;flex-wrap:wrap}}.tab{{text-decoration:none;color:#a19d97;padding:6px 12px;border-radius:999px}}\
            .tab.on{{background:#2b2a27;color:#fff}}.cards{{display:grid;grid-template-columns:repeat(auto-fill,minmax(200px,1fr));gap:10px}}.kv td{{padding:3px 4px;font-size:13px;border:0}}.kv td:first-child{{color:#a19d97;width:45%}}.kv td:last-child{{word-break:break-word}}\
            .card{{background:#1d1c1a;border:1px solid #2a2927;border-radius:12px;padding:12px 14px}}.card b{{display:block;font-size:20px;margin-top:2px}}\
            progress{{width:100%;accent-color:#ddd}}</style><header><h1>jaskTV server</h1><nav>{nav}</nav>{}</header>{note}{body}",
            if page == "overview" { "./" } else { "../" },
            if self.account_panel.is_empty() { String::new() } else { format!("<a class=tab style=margin-left:auto href=\"{}\" target=_blank>Account dashboard ↗</a>", escape(&self.account_panel)) })
    }

    /// Everything this server knows and does, and nothing that's a device's job (playlist catalogues matched to TMDB
    /// belong to devices): the account it's on, the library it shares, the devices it sees, the settings it has from
    /// them, the services it runs, and its caches.
    fn overview_page(&self) -> String {
        let h = self.health(true);
        let e = |t: &str| escape(t);
        let mut out = String::new();
        // Not signed in: the sign-in (QR and code) comes first, it's the one thing to do.
        if matches!(self.link.status(), Status::Pairing { .. }) {
            let page = self.setup_page();
            if let Some(i) = page.find("<h2>") { out += &page[i..]; }
        }
        let on = |b: bool, yes: &str, no: &str| if b { format!("<span class=ok>● {yes}</span>") } else { format!("<span class=warn>● {no}</span>") };
        let account = match self.link.status() {
            Status::SignedIn { email } => format!("{}<div class=dim>{} · syncs settings and lets your devices find this server</div>", on(true, "Signed in", ""), e(&email)),
            Status::Pairing { .. } => format!("{}<div class=dim>See above</div>", on(false, "", "Not signed in")),
            Status::Waiting(m) => on(false, "", &e(&m)),
            Status::Standalone => "<span class=dim>Not on a jaskTV account: devices reach it by its address</span>".into(),
        };
        let media = self.media.as_ref().map(|m| m.status()).unwrap_or_default();
        let downloads = self.library.as_ref().map(|l| l.list()).unwrap_or_default();
        let queue = downloads["items"].as_array().map(|a| a.iter().filter(|i| i["state"] != "done").count()).unwrap_or(0);
        let kept = downloads["items"].as_array().map(|a| a.iter().filter(|i| i["state"] == "done").count()).unwrap_or(0);
        let devices = self.lan.linked();
        let size = |p: std::path::PathBuf| { fn walk(p: &std::path::Path, n: &mut u64, depth: u8) {
            if depth > 6 { return; } let Ok(rd) = std::fs::read_dir(p) else { return };
            for e in rd.flatten() { match e.metadata() { Ok(m) if m.is_dir() => walk(&e.path(), n, depth + 1), Ok(m) => *n += m.len(), _ => {} } } }
            let mut n = 0; walk(&p, &mut n, 0); format!("{:.1} GB", n as f64 / 1e9) };
        let svc = |k: &str, what: &str| { let v = &h["services"][k]; format!("<tr><td><b>{what}</b> <span class=dim>{k} {}</span></td><td>{}</td></tr>", e(v["version"].as_str().unwrap_or("")), on(v["running"] == true, "Running", "Stopped")) };
        let card = |t: &str, v: String| format!("<div class=card><span class=dim>{t}</span><div style=margin-top:4px>{v}</div></div>");
        out += "<div class=cards>";
        out += &card("jaskTV account", account);
        out += &card("Library it shares", format!("<b>{}</b><div class=dim>files, {} identified · <a href=admin/library>open</a></div>", media["files"], media["matched"]));
        out += &card("Kept for devices", format!("<b>{kept}</b><div class=dim>{queue} downloading · {} · <a href=admin/downloads>open</a></div>",
            downloads["free"].as_u64().map(|f| format!("{:.0} GB free", f as f64 / 1e9)).unwrap_or_default()));
        out += &card("Devices it sees", if devices.is_empty() { "<span class=dim>None on this network right now</span>".into() } else { devices.iter().map(|d| format!("<div>{}</div>", e(d))).collect::<String>() });
        out += "</div>";
        out += "<h2>What it runs</h2><table>";
        out += &svc("torrserver", "Torrent streaming");
        out += &svc("prowlarr", "Torrent search");
        out += &format!("<tr><td><b>Matching</b> <span class=dim>titles to TMDB for your devices, shared through the account</span></td><td>{}</td></tr>",
            on(h["matching"].is_object(), "Running", "Off"));
        out += &format!("<tr><td><b>Library</b> <span class=dim>scans {} folders every 30 minutes</span></td><td>{}</td></tr>",
            media["folders"].as_array().map(|a| a.len()).unwrap_or(0), on(true, "Running", ""));
        out += "</table><p class=dim><a href=admin/services>Manage services</a></p>";
        out += &format!("<h2>Caches</h2><table><tr><td>Posters and backdrops</td><td>{}</td></tr><tr><td>Title details (TMDB, scores)</td><td>{}</td></tr><tr><td>Playlist lists for devices</td><td>{}</td></tr><tr><td>Torrent data</td><td>{}</td></tr></table>",
            size(base_dir().join("cache").join("images")), size(base_dir().join("cache").join("meta")), size(base_dir().join("cache").join("provider")), size(base_dir().join("services").join("torrserver")));
        out += &settings_section(&self.link.synced(|s| s.settings.clone()));
        // Updating: the build staged beside the server, one click.
        out += &format!("<h2>Version</h2><p>This server runs <b>{}</b>.</p>", env!("CARGO_PKG_VERSION"));
        match update::staged_version() {
            Some(v) => out += &format!("<form method=post action=admin/update class=row><span>Update ready: <b>{}</b></span><button>Update and restart</button>\
                <span class=dim>About 10 seconds; the previous build is kept.</span></form>", e(&v)),
            None => out += "<p class=dim>No update waiting.</p>",
        }
        out
    }

    fn downloads_page(&self) -> String {
        let Some(l) = &self.library else { return "<p>No downloads.</p>".into() };
        let list = l.list();
        let e = |t: &str| escape(t);
        let mut out = format!("<p class=dim>Copies your devices asked this server to keep. Saved in <code>{}</code> · {}</p><table class=titles>",
            e(&l.dir().display().to_string()), list["free"].as_u64().map(|f| format!("{:.0} GB free", f as f64 / 1e9)).unwrap_or_default());
        let items = list["items"].as_array().cloned().unwrap_or_default();
        if items.is_empty() { out += "<tr><td class=dim>Nothing yet. On a phone or TV: Download → Save to Home library.</td></tr>"; }
        for i in items {
            let title = match (i["season"].as_i64(), i["episode"].as_i64()) {
                (Some(s), Some(ep)) => format!("{} · S{s} E{ep}", i["title"].as_str().unwrap_or("")),
                _ => i["title"].as_str().unwrap_or("").to_string(),
            };
            let (got, size) = (i["got"].as_u64().unwrap_or(0), i["size"].as_u64().unwrap_or(0));
            let state = match i["state"].as_str().unwrap_or("") {
                "done" => format!("Saved · {:.1} GB", size as f64 / 1e9),
                "running" if size > 0 => format!("<progress value={got} max={size}></progress> {:.1} of {:.1} GB", got as f64 / 1e9, size as f64 / 1e9),
                "running" => format!("Saving · {:.1} GB", got as f64 / 1e9),
                "failed" => format!("<span class=warn>{}</span>", e(i["error"].as_str().unwrap_or("Failed"))),
                _ => "Waiting its turn".into(),
            };
            let poster = i["poster"].as_str().map(|p| format!("<img src=\"{}\">", e(p))).unwrap_or_else(|| "<div class=noimg></div>".into());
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
        for i in &indexers { out += &format!("<tr><td>{}</td></tr>", escape(i["name"].as_str().unwrap_or("?"))); }
        out += "</table><form method=post action=admin/trackers class=row><input type=hidden name=back value=services><button>Add the starter sites</button></form>";
        out
    }

    /// The page at core's address: sign-in while it isn't signed in, then where it stands. Never shows the secret.
    fn setup_page(&self) -> String {
        let body = match self.link.status() {
            Status::Standalone => "<p>This server isn't connected to a jaskTV account (no <code>account_server</code> in its config). \
                Devices can still use it by the address printed in its console.</p>".to_string(),
            Status::Waiting(message) => format!("<p>{}</p>", escape(&message)),
            Status::Pairing { code, link, fingerprint } => {
                let qr = qrcode::QrCode::new(link.as_bytes()).map(|q| q.render::<qrcode::render::svg::Color>()
                    .min_dimensions(240, 240).dark_color(qrcode::render::svg::Color("#111"))
                    .light_color(qrcode::render::svg::Color("#fff")).build()).unwrap_or_default();
                format!("<h2>Sign this server in to your account</h2>\
                    <p>On your phone: jaskTV → Settings → Account → <b>Sign in a TV</b>, then scan this code.</p>\
                    <div class=qr>{qr}</div>\
                    <p>Or enter <b class=code>{} {}</b>. Your phone should show <b>{}</b>.</p>\
                    <p class=dim>The code changes every few minutes; this page shows the current one when reloaded.</p>",
                    &code[..4], &code[4..], escape(&fingerprint))
            }
            Status::SignedIn { email } => format!("<h2>Signed in</h2><p>This server is on the jaskTV account <b>{}</b>. \
                Your signed-in devices find it on their own.</p>", escape(&email)),
        };
        format!("<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>\
            <title>jaskTV server</title><style>body{{font:16px/1.5 system-ui,sans-serif;max-width:560px;margin:40px auto;padding:0 16px;\
            background:#141413;color:#ecebe8}}h1{{font-size:22px}}.qr svg{{background:#fff;padding:12px;border-radius:12px}}\
            .code{{font-family:ui-monospace,monospace;letter-spacing:.1em}}.dim{{color:#a19d97;font-size:14px}}code{{color:#a19d97}}</style>\
            <h1>jaskTV server {}</h1>{body}", env!("CARGO_PKG_VERSION"))
    }
}

/// The settings your devices sync, as people read them: grouped (everywhere, then per kind of device), values in
/// words, and anything that is a credential masked to its last four characters.
fn settings_section(settings: &std::collections::BTreeMap<String, Value>) -> String {
    fn secret(name: &str) -> bool {
        let n = name.to_ascii_lowercase();
        ["key", "password", "pass", "secret", "token", "auth", "cookie"].iter().any(|w| n.ends_with(w) || n.contains(&format!("{w}_")))
    }
    fn mask(v: &str) -> String {
        let tail: String = v.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        if v.chars().count() <= 6 { "set".into() } else { format!("set ••••{tail}") }
    }
    fn words(name: &str, v: &Value) -> String {
        match v {
            Value::Null => "—".into(),
            Value::Bool(b) => if *b { "On".into() } else { "Off".into() },
            Value::String(t) if secret(name) => mask(t),
            Value::String(t) if t.is_empty() => "—".into(),
            Value::String(t) => t.clone(),
            Value::Number(n) => n.to_string(),
            Value::Array(a) if a.is_empty() => "none".into(),
            Value::Array(a) => a.iter().map(|x| match x { Value::Object(o) => o.get("name").or(o.get("title")).and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("{} fields", o.len())), _ => words(name, x) }).collect::<Vec<_>>().join(", "),
            Value::Object(o) => o.iter().map(|(k, x)| format!("{k}: {}", if secret(k) || secret(name) && k.contains("pass") { match x { Value::String(t) => mask(t), _ => "set".into() } } else { words(k, x) })).collect::<Vec<_>>().join(" · "),
        }
    }
    // A JSON string holding JSON (some devices store lists that way) is read as what it holds.
    let value = |v: &Value| match v { Value::String(t) if t.starts_with('[') || t.starts_with('{') => serde_json::from_str(t).unwrap_or(v.clone()), _ => v.clone() };
    let label = |k: &str| { let mut out = String::new(); for (i, c) in k.chars().enumerate() { if c.is_uppercase() && i > 0 { out.push(' '); } out.push(if i == 0 { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() }); } out };
    if settings.is_empty() { return "<h2>Settings from your devices</h2><p class=dim>None yet.</p>".into(); }
    let mut groups: Vec<(&str, Vec<(String, String)>)> = vec![("Everywhere", vec![]), ("Phones", vec![]), ("Tablets", vec![]), ("TVs", vec![])];
    for (k, v) in settings {
        let (g, name) = match k.split_once('.') { Some(("phone", n)) => (1, n), Some(("tablet", n)) => (2, n), Some(("tv", n)) => (3, n), _ => (0, k.as_str()) };
        groups[g].1.push((label(name), words(name, &value(v))));
    }
    let mut out = String::from("<h2>Settings from your devices</h2><div class=cards style=grid-template-columns:repeat(auto-fill,minmax(300px,1fr))>");
    for (g, rows) in groups.iter().filter(|(_, r)| !r.is_empty()) {
        out += &format!("<div class=card><span class=dim>{g}</span><table class=kv>{}</table></div>",
            rows.iter().map(|(k, v)| format!("<tr><td>{}</td><td title=\"{}\">{}</td></tr>", escape(k), escape(v), escape(&if v.chars().count() > 60 { format!("{}…", v.chars().take(60).collect::<String>()) } else { v.clone() }))).collect::<String>());
    }
    out + "</div><p class=dim>Synced through your jaskTV account. Keys and passwords show only their last four characters.</p>"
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

fn json_response(v: Value) -> Reply {
    Response::from_string(v.to_string()).with_header(header("Content-Type", "application/json; charset=utf-8"))
}

fn html(text: String) -> Reply {
    Response::from_string(text).with_header(header("Content-Type", "text/html; charset=utf-8"))
}

fn escape(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }

fn decode(s: &str) -> String {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) { out.push(h * 16 + l); i += 3; continue; }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(q: &str) -> HashMap<String, String> {
    q.split('&').filter(|p| !p.is_empty()).map(|p| match p.split_once('=') {
        Some((k, v)) => (decode(k), decode(v)),
        None => (decode(p), String::new()),
    }).collect()
}

/// `jasktv-core compare-matches <app database> [per kind]`: runs core's matcher over a sample of the app's own film
/// matches (each kind: matched by id, by title and year, ambiguous, unmatched) and lists where they disagree.
/// Needs the TMDB key in JASKTV_TMDB_KEY. Makes real TMDB requests (about 4 × per kind).
fn compare_matches(link: Arc<Link>, args: Vec<String>) {
    let db_path = args.first().unwrap_or_else(|| fail("usage: compare-matches <app database> [per kind]"));
    let per: usize = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(25);
    let key = std::env::var("JASKTV_TMDB_KEY").unwrap_or_else(|_| fail("set JASKTV_TMDB_KEY"));
    let tmp = std::env::temp_dir().join(format!("jasktv-compare-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let provider = provider::Provider::new(tmp.join("provider"), link.clone(), true);
    let m = matcher::Matcher::new(tmp.join("core.db"), link, provider, false).unwrap_or_else(|e| fail(&e));
    let app = rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap_or_else(|e| fail(&e.to_string()));
    let (mut same, mut total) = (0, 0);
    for kind in ["validated-provider-tmdb", "exact-title-year", "ambiguous", "unmatched"] {
        let mut st = app.prepare("SELECT m.name, m.year, m.tmdbId, l.tmdbId FROM movie_identity_matches l JOIN movies m
            ON m.sourceId = l.sourceId AND m.streamId = l.streamId WHERE l.provenance = ? AND l.manual = 0 ORDER BY random() LIMIT ?").unwrap();
        let rows: Vec<(String, Option<i32>, Option<String>, Option<i64>)> = st.query_map(rusqlite::params![kind, per as i64],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().filter_map(Result::ok).collect();
        let mut agree = 0;
        for (name, year, hint, want) in &rows {
            match m.check(&key, name, *year, hint.as_deref()) {
                Ok((got, how)) if got == *want && how == kind => agree += 1,
                Ok((got, how)) => println!("  {kind}: {name:?} → app {want:?}, core {got:?} {how}"),
                Err(e) => println!("  {kind}: {name:?} → error {e}"),
            }
        }
        println!("{kind}: {agree} of {} agree", rows.len());
        same += agree; total += rows.len();
    }
    println!("overall: {same} of {total}");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The Xtream playlists on the account, by source key.
fn m_sources(link: &Link) -> Vec<String> {
    link.synced(|s| s.playlists.values().filter(|p| p["kind"].as_str() == Some("XTREAM"))
        .map(|p| provider::source_key("XTREAM", p["url"].as_str().unwrap_or(""), p["username"].as_str().unwrap_or(""))).collect())
}

/// Adds the services to jasktv-core.json (keeping everything else in it).
fn write_config_services(names: &[String]) {
    let path = base_dir().join("jasktv-core.json");
    let mut v: Value = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    v["services"] = json!(names);
    // Core reaches the services it runs on this machine.
    if names.iter().any(|n| n == "prowlarr") && v["prowlarr_url"].as_str().unwrap_or("").is_empty() {
        v["prowlarr_url"] = json!(format!("http://127.0.0.1:{}", services::PROWLARR_PORT));
    }
    if let Err(e) = std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap_or_default()) { fail(&format!("can't write {}: {e}", path.display())); }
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
        if role == "helper" { limits.push_str("CPUQuota=100%\nMemoryMax=1G\n"); }
        let root = std::env::var("USER").map(|u| u == "root").unwrap_or(false) || std::env::var("HOME").map(|h| h == "/root").unwrap_or(false);
        let unit = format!("[Unit]\nDescription=jasktv-core\nAfter=network-online.target\nWants=network-online.target\n\n\
            [Service]\nExecStart={}\nWorkingDirectory={}\nRestart=on-failure\nRestartSec=10\n{limits}\n[Install]\nWantedBy={}\n",
            exe.display(), base_dir().display(), if root { "multi-user.target" } else { "default.target" });
        let (dir, scope): (std::path::PathBuf, &[&str]) = if root { ("/etc/systemd/system".into(), &[]) } else {
            let home = std::env::var("HOME").unwrap_or_else(|_| fail("HOME isn't set"));
            (std::path::Path::new(&home).join(".config/systemd/user"), &["--user"])
        };
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("jasktv-core.service"), unit).unwrap_or_else(|e| fail(&e.to_string()));
        let systemctl = |args: &[&str]| std::process::Command::new("systemctl").args(scope).args(args).status().is_ok_and(|s| s.success());
        if systemctl(&["daemon-reload"]) && systemctl(&["enable", "--now", "jasktv-core"]) {
            eprintln!("jasktv-core: installed and started (systemctl {}status jasktv-core).", if root { "" } else { "--user " });
        } else {
            eprintln!("jasktv-core: wrote {}; start it with: systemctl {}enable --now jasktv-core", dir.join("jasktv-core.service").display(), if root { "" } else { "--user " });
        }
        if !root { eprintln!("To keep it running when you're logged out: sudo loginctl enable-linger $USER"); }
    }
    #[cfg(windows)]
    {
        // Needs an administrator terminal: a boot task (runs with nobody signed in) and firewall rules can't be made
        // otherwise. `net session` only succeeds as administrator.
        let admin = std::process::Command::new("net").arg("session").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
            .status().is_ok_and(|s| s.success());
        if !admin { fail("run this from an administrator terminal (right-click Terminal → Run as administrator), once"); }
        let dir = base_dir();
        // The launcher keeps core's output in core.log (a boot task has no console).
        let launcher = dir.join("run-core.cmd");
        std::fs::write(&launcher, RUN_CORE_CMD).unwrap_or_else(|e| fail(&e.to_string()));
        let run = |args: &[&str]| std::process::Command::new(args[0]).args(&args[1..]).stdout(std::process::Stdio::null())
            .status().is_ok_and(|s| s.success());
        let task = format!("cmd.exe /c \"\"{}\"\"", launcher.display());
        if !run(&["schtasks", "/Create", "/F", "/TN", "jasktv-core", "/SC", "ONSTART", "/RU", "SYSTEM", "/RL", "HIGHEST", "/TR", &task]) {
            fail("couldn't create the startup task");
        }
        // Firewall: allow core and the services core runs, on private networks only. Windows' own "Block" rules from a
        // dismissed prompt are named after the program; those go.
        let programs = [("jasktv-core", exe.clone()),
            ("jaskTV TorrServer", dir.join(r"services\torrserver\TorrServer.exe")),
            ("jaskTV Prowlarr", dir.join(r"services\prowlarr\Prowlarr\Prowlarr.exe"))];
        for (name, program) in &programs {
            let file = program.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
            run(&["netsh", "advfirewall", "firewall", "delete", "rule", &format!("name={file}")]);
            run(&["netsh", "advfirewall", "firewall", "delete", "rule", &format!("name={name}")]);
            let ok = run(&["netsh", "advfirewall", "firewall", "add", "rule", &format!("name={name}"), "dir=in", "action=allow",
                &format!("program={}", program.display()), "profile=private", "enable=yes"]);
            eprintln!("firewall: {} {}", if ok { "allowed" } else { "couldn't allow" }, program.display());
        }
        // The old login launcher, if there is one: the boot task replaces it.
        if let Ok(appdata) = std::env::var("APPDATA") {
            let _ = std::fs::remove_file(std::path::Path::new(&appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup\jasktv-core.vbs"));
        }
        eprintln!("jasktv-core: starts with Windows now (task \"jasktv-core\"), signed in or not.");
        eprintln!("Start it now without restarting: schtasks /Run /TN jasktv-core   (stop any copy already running first)");
        eprintln!("To undo: schtasks /Delete /TN jasktv-core /F, and remove the three \"jasktv-core\"/\"jaskTV …\" firewall rules.");
    }
    let _ = exe;
}


/// Core's live connection to the account server (the same one the apps hold): whenever records change, core reads
/// them and runs any command for it (collection "cmd", key "<core id>/<id>", value {action, at, …}), then writes the
/// command back with {done, ok, message}. A command older than five minutes is answered "expired", never run, so a
/// core coming back after a while (or reading the account from the start) doesn't replay old ones.
fn live(core: Arc<Core>) {
    use tungstenite::client::IntoClientRequest;
    let mut backoff = 5;
    loop {
        let Some((base, token)) = core.link.live_target() else { std::thread::sleep(Duration::from_secs(10)); continue };
        let url = format!("{}/v1/live", base.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1));
        let mut request = match url.as_str().into_client_request() { Ok(r) => r, Err(e) => { eprintln!("live: {e}"); return; } };
        if let Ok(v) = format!("Bearer {token}").parse() { request.headers_mut().insert("Authorization", v); }
        match tungstenite::connect(request) {
            Ok((mut ws, _)) => {
                backoff = 5;
                let timeout = Some(Duration::from_secs(25));
                match ws.get_mut() {
                    tungstenite::stream::MaybeTlsStream::Plain(s) => { let _ = s.set_read_timeout(timeout); }
                    tungstenite::stream::MaybeTlsStream::Rustls(s) => { let _ = s.get_mut().set_read_timeout(timeout); }
                    _ => {}
                }
                let mut quiet = 0;
                loop {
                    match ws.read() {
                        Ok(tungstenite::Message::Text(text)) => {
                            quiet = 0;
                            if text.contains("\"t\":\"records\"") || text.contains("\"t\":\"hello\"") { run_commands(&core); }
                        }
                        Ok(_) => quiet = 0,
                        Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                            // Quiet: keep the connection alive (the server answers "ping" with "pong"); give up after a minute of silence.
                            quiet += 1;
                            if quiet > 2 || ws.send(tungstenite::Message::Text("ping".into())).is_err() { break; }
                        }
                        Err(_) => break,
                    }
                }
            }
            Err(tungstenite::Error::Http(r)) if r.status() == 401 => { std::thread::sleep(Duration::from_secs(30)); }
            Err(e) => { eprintln!("live: can't reach the account server: {e}"); }
        }
        std::thread::sleep(Duration::from_secs(backoff));
        backoff = (backoff * 2).min(120);
    }
}

fn run_commands(core: &Core) {
    core.link.catch_up_now();
    for (key, mut cmd) in core.link.take_commands() {
        let age = core.link.server_now() - cmd["at"].as_i64().unwrap_or(0);
        let action = cmd["action"].as_str().unwrap_or("").to_string();
        let result: Result<String, String> = if !(0..5 * 60_000).contains(&age) { Err("expired before this core saw it".into()) } else {
            match action.as_str() {
                "refresh-lists" => { core.provider.refresh_now(); Ok("refreshing every list now".into()) }
                "restart" => match cmd["service"].as_str().and_then(services::Kind::from_name) {
                    Some(k) => core.services.restart(k),
                    None => Err("unknown service".into()),
                },
                "add-trackers" => core.services.add_starter_trackers(),
                "status" => Ok("status sent".into()),
                _ => Err(format!("this core doesn't know \"{action}\"")),
            }
        };
        eprintln!("command {action}: {}", match &result { Ok(m) => m.clone(), Err(e) => format!("failed: {e}") });
        cmd["done"] = json!(core.link.server_now());
        cmd["ok"] = json!(result.is_ok());
        cmd["message"] = json!(match result { Ok(m) | Err(m) => m });
        if let Err(e) = core.link.put_record("cmd", &key, cmd) { eprintln!("command {action}: couldn't write the result: {e}"); }
        core.status_now.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
