//! Filling in a source on a phone, for a TV: while the form is on the TV's screen it shows a code to scan, which opens a page
//! of this core's with the same form. No account and no app are needed, only the same home network.
//!
//! The page has a server of its own, open only while the form is, at an address nobody can guess. All it can do is add one
//! source, and it shows nothing of what is here.
use crate::messages;
use crate::Core;
use serde_json::{json, Value};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

/// A form nobody closed goes by itself.
const LONGEST: Duration = Duration::from_secs(15 * 60);
const PAGE: &str = include_str!("phone_form.html");

struct Open {
    server: Arc<Server>,
    shut: Arc<AtomicBool>,
    address: String,
    added: Arc<Mutex<Option<Value>>>,
    /// The form this page was opened for; another requested form closes it and opens a new path.
    form: String,
    /// The last form's QR rows, kept while a TV polls the same form every second.
    qr: Option<(String, Vec<String>)>,
    #[cfg(test)]
    qr_builds: usize,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.shut.store(true, Ordering::Release);
        self.server.unblock();
    }
}

#[derive(Default)]
pub(crate) struct PhoneForm(Mutex<Option<Open>>);

impl PhoneForm {
    /// A form's name (`xtream`, `addon`, `jellyfin`) as long as it's on the screen, which opens the page or says what came of it;
    /// `close` when it goes.
    pub(super) fn action(&self, core: &Weak<Core>, action: &str) -> (u16, Value) {
        let mut at = self.0.lock().unwrap();
        match action {
            "close" => *at = None,
            _ => {
                let stale = at.as_ref().is_none_or(|o| o.form.as_str() != action || (o.shut.load(Ordering::Acquire) && o.added.lock().unwrap().is_none()));
                if stale { *at = open(core.clone(), crate::lan_ip(), action.to_string()); }
                if at.is_none() { return (500, messages::value(messages::PHONE_FORM_COULDNT_OPEN, "This TV couldn’t open its page.")); }
            }
        }
        let Some(o) = at.as_mut() else { return (200, json!({ "open": false })) };
        // The part after # tells the page which form to begin with; only a changed form has a new code.
        if o.qr.as_ref().is_none_or(|(was, _)| was.as_str() != action) {
            #[cfg(test)]
            {
                o.qr_builds += 1;
            }
            o.qr = Some((action.to_string(), qr(&format!("{}#{action}", o.address))));
        }
        let rows = &o.qr.as_ref().unwrap().1;
        (200, json!({ "open": true, "address": o.address, "qr": rows, "added": *o.added.lock().unwrap() }))
    }
}

/// A QR code as module rows of '1' dark and '0' light, for a client to draw.
pub fn qr(text: &str) -> Vec<String> {
    let Ok(q) = qrcode::QrCode::new(text.as_bytes()) else { return Vec::new() };
    q.to_colors().chunks(q.width()).map(|r| r.iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect()).collect()
}

fn open(core: Weak<Core>, here: String, form: String) -> Option<Open> {
    let server = Arc::new(Server::http("0.0.0.0:0").ok()?);
    let port = server.server_addr().to_ip()?.port();
    let path = format!("/{}", jasktv_engine::crypto::random_secret(16));
    let (shut, added) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
    let address = format!("http://{here}:{port}{path}");
    let (s, over, done) = (server.clone(), shut.clone(), added.clone());
    let page_form = form.clone();
    std::thread::Builder::new().name("phone-form".into()).spawn(move || {
        let until = Instant::now() + LONGEST;
        while !over.load(Ordering::Acquire) && Instant::now() < until {
            let Ok(Some(request)) = s.recv_timeout(Duration::from_millis(500)) else { continue };
            // One source, and the page has done what it's for.
            if let Some(v) = answer(&core, request, &path, &page_form) { *done.lock().unwrap() = Some(v); break; }
        }
        over.store(true, Ordering::Release);
    }).ok()?;
    Some(Open {
        server,
        shut,
        address,
        added,
        form,
        qr: None,
        #[cfg(test)]
        qr_builds: 0,
    })
}

/// Answers one request. What was added, tagged with the requested form, when that is what it did.
fn answer(core: &Weak<Core>, mut request: Request, path: &str, form: &str) -> Option<Value> {
    let say = |request: Request, code: u16, kind: &str, body: String| {
        let headers = [("Content-Type", kind), ("Cache-Control", "no-store"), ("X-Content-Type-Options", "nosniff"), ("X-Frame-Options", "DENY")];
        let r = headers.into_iter().filter_map(|(k, v)| Header::from_bytes(k, v).ok()).fold(Response::from_string(body).with_status_code(code), |r, h| r.with_header(h));
        let _ = request.respond(r);
    };
    if request.url() != path { say(request, 404, "text/plain", String::new()); return None; }
    match request.method() {
        Method::Get => { say(request, 200, "text/html; charset=utf-8", PAGE.into()); None }
        Method::Post => {
            let mut sent = Vec::new();
            let read = request.as_reader().take(8192).read_to_end(&mut sent);
            let sent = read.ok().and_then(|_| serde_json::from_slice::<Value>(&sent).ok());
            let (code, mut v) = match (sent, core.upgrade()) { (Some(v), Some(core)) => add(&core, v), _ => (400, messages::value(messages::PHONE_FORM_NOT_RECEIVED, "That didn’t arrive. Try again.")) };
            let ok = code == 200 && v["error"].is_null();
            let said = if ok { json!({ "ok": true }) } else { failed(&v) };
            say(request, if ok { 200 } else { 400 }, "application/json", said.to_string());
            if ok { v["form"] = json!(form); }
            ok.then_some(v)
        }
        _ => { say(request, 405, "text/plain", String::new()); None }
    }
}

/// A failed add keeps the reason core gave: its code only when it has one, and the generic code only when there are no words.
fn failed(v: &Value) -> Value {
    let error = v["error"].as_str().filter(|e| !e.is_empty());
    let code = v["code"].as_str().filter(|c| !c.is_empty());
    match (code, error) {
        (Some(code), Some(error)) => messages::value(code, error),
        (None, Some(error)) => json!({ "error": error }),
        (Some(code), None) => messages::value(code, "That didn’t work. Try again."),
        (None, None) => messages::value(messages::PHONE_FORM_FAILED, "That didn’t work. Try again."),
    }
}

/// Adds it as the app's own form would.
fn add(core: &Core, mut v: Value) -> (u16, Value) {
    let kind = v["kind"].as_str().unwrap_or("").to_string();
    let body = |v: &Value| v.to_string().into_bytes();
    let server = match kind.as_str() {
        "jellyfin" => Some(super::media_servers::Kind::Jellyfin),
        "emby" => Some(super::media_servers::Kind::Emby),
        "silo" => Some(super::media_servers::Kind::Silo),
        "plex" => Some(super::media_servers::Kind::Plex),
        _ => None,
    };
    let (code, mut out) = match (kind.as_str(), server) {
        ("addon", _) => core.api.addons.action(core, "add", Some(&body(&v))),
        // Plex signs in with an address and token; the other three with a username and password.
        (_, Some(kind)) => core.api.servers.action(core, kind, if kind == super::media_servers::Kind::Plex { "connect" } else { "password" }, Some(&body(&v))),
        ("xtream" | "m3u" | "stalker", _) => { v["kind"] = json!(kind.to_uppercase()); super::add_playlist(core, Some(&body(&v))) }
        _ => {
            // The person's own MDBList key, saved like the settings page does.
            if kind == "mdblist" {
                let key = v["key"].as_str().map(str::trim).unwrap_or("");
                if key.is_empty() { return (400, messages::value(messages::PHONE_FORM_MDBLIST_KEY, "Paste your MDBList key.")); }
                return match core.link.put_record("st", "mdblistKey", json!(key)) {
                    Ok(()) => (200, json!({ "what": "mdblist" })),
                    Err(e) => (400, json!({ "error": e })),
                };
            }
            return (400, messages::value(messages::PHONE_FORM_NOT_RECEIVED, "That didn’t arrive. Try again."));
        }
    };
    let what = match kind.as_str() { "addon" | "jellyfin" | "emby" | "silo" | "plex" => kind.as_str(), _ => "playlist" };
    if code == 200 && out["error"].is_null() { out = json!({ "what": what, "uid": out["uid"] }); }
    (code, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exported QR maker answers square module rows for short and long addresses alike.
    #[test]
    fn the_qr_maker_makes_square_module_rows_for_short_and_long_text() {
        let long = format!("https://a.invalid/{}", "x".repeat(200));
        for text in ["https://a.invalid/join#c=ABCD2345", long.as_str()] {
            let rows = crate::qr(text);
            assert!(rows.len() >= 21 && rows.iter().all(|r| r.len() == rows.len()), "{} rows", rows.len());
            assert!(rows.iter().all(|r| r.bytes().all(|b| b == b'0' || b == b'1')));
            assert!(rows.iter().any(|r| r.contains('1')));
        }
    }

    /// The page is only at its own address, adds nothing it can't read, and is gone when the form closes.
    #[test]
    fn the_page_is_there_only_while_the_form_is() {
        let form = PhoneForm(Mutex::new(open(Weak::new(), "127.0.0.1".into(), "xtream".into())));
        let core = Weak::new();
        let v = form.action(&core, "xtream").1;
        let at = v["address"].as_str().unwrap().to_string();
        assert!(v["qr"].as_array().unwrap().len() > 20 && v["added"].is_null());
        assert!(ureq::get(&at).call().unwrap().into_string().unwrap().contains("Add to your TV"));
        let (root, secret) = at.rsplit_once('/').unwrap();
        assert!(secret.len() >= 16);
        let code = |r: Result<ureq::Response, ureq::Error>| match r { Ok(r) => r.status(), Err(ureq::Error::Status(c, _)) => c, Err(_) => 0 };
        assert_eq!([code(ureq::get(root).call()), code(ureq::get(&format!("{root}/x")).call()), code(ureq::post(&at).send_string("{")), code(ureq::put(&at).call())], [404, 404, 400, 405]);
        assert_eq!(form.action(&core, "close").1["open"], false);
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(code(ureq::get(&at).timeout(Duration::from_secs(1)).call()), 0);
    }

    /// A TV polls the same form every second: its QR rows stay built until the form changes.
    #[test]
    fn a_polled_phone_form_reuses_its_qr_rows_until_the_form_changes() {
        let form = PhoneForm(Mutex::new(open(Weak::new(), "127.0.0.1".into(), "xtream".into())));
        let weak = Weak::new();
        let builds = || form.0.lock().unwrap().as_ref().unwrap().qr_builds;
        let first = form.action(&weak, "xtream").1;
        assert_eq!(builds(), 1);
        for _ in 0..5 {
            let again = form.action(&weak, "xtream").1;
            assert_eq!(again["qr"], first["qr"], "the same form keeps its code");
        }
        assert_eq!(builds(), 1, "a poll for the same form rebuilt its QR");
        let other = form.action(&weak, "jellyfin").1;
        assert_eq!(builds(), 1, "another form opens a fresh page with its own QR");
        assert_ne!(other["qr"], first["qr"]);
        let _ = form.action(&weak, "close");
    }

    /// Another form gets a fresh path, and the old page stops answering so its submission can't reach the new form.
    #[test]
    fn another_form_closes_the_old_page_and_opens_a_new_path() {
        let form = PhoneForm(Mutex::new(None));
        let weak = Weak::new();
        let old = form.action(&weak, "jellyfin").1["address"].as_str().unwrap().to_string();
        let new = form.action(&weak, "emby").1["address"].as_str().unwrap().to_string();
        assert_ne!(old, new, "a different requested form gets its own page path");
        let code = |r: Result<ureq::Response, ureq::Error>| match r { Ok(r) => r.status(), Err(ureq::Error::Status(c, _)) => c, Err(_) => 0 };
        let gone = (0..40).any(|_| {
            if code(ureq::get(&old).timeout(Duration::from_millis(100)).call()) == 0 { return true; }
            std::thread::sleep(Duration::from_millis(25));
            false
        });
        assert!(gone, "the old form's page stops answering");
        assert_eq!(code(ureq::get(&new).timeout(Duration::from_secs(1)).call()), 200);
        let _ = form.action(&weak, "close");
    }

    /// What the phone added is tagged with the form the TV asked the page for.
    #[test]
    fn what_the_phone_added_carries_the_requested_form() {
        let dir = std::env::temp_dir().join(format!("jasktv-phone-form-tag-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = Arc::new(test_core(&dir));
        let weak = Arc::downgrade(&core);
        let form = PhoneForm(Mutex::new(None));
        let at = form.action(&weak, "mdblist").1["address"].as_str().unwrap().to_string();
        let r = ureq::post(&at).send_string(&json!({ "kind": "mdblist", "key": "tag-key" }).to_string()).unwrap();
        assert_eq!(r.status(), 200);
        let mut v = form.action(&weak, "mdblist").1;
        for _ in 0..100 {
            if !v["added"].is_null() { break; }
            std::thread::sleep(Duration::from_millis(10));
            v = form.action(&weak, "mdblist").1;
        }
        assert_eq!((v["added"]["what"].as_str(), v["added"]["form"].as_str()), (Some("mdblist"), Some("mdblist")));
        let _ = form.action(&weak, "close");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A core over `dir` with nothing in it: no playlists, no library, no account.
    fn test_core(dir: &std::path::Path) -> Core {
        let link = crate::link::Link::load(dir.join("jasktv-core-state.json"), "", 7000, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("cache/provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("cache/core.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache/guides"));
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let images = Arc::new(crate::images::Images::new(dir.join("cache/images"), 0));
        let search = crate::search::Search::new(crate::Config::default(), services.clone());
        Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: vec![],
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images,
            meta: Arc::new(crate::meta::Meta::new(dir.join("cache/meta"))),
            anime: crate::anime::Anime::nobody(&dir.join("cache/meta/anilist")),
            library: None, media: None, api: super::super::Api::new(dir.join("cache/api")),
        }
    }

    /// An empty key from the phone page is refused before it can replace the one already saved.
    #[test]
    fn a_blank_mdblist_key_from_the_phone_keeps_the_saved_one() {
        let dir = std::env::temp_dir().join(format!("jasktv-phone-mdblist-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = test_core(&dir);
        core.link.put_record("st", "mdblistKey", json!("saved-key")).unwrap();
        for blank in ["", "   "] {
            let (code, v) = add(&core, json!({ "kind": "mdblist", "key": blank }));
            assert_eq!((code, v["error"].as_str()), (400, Some("Paste your MDBList key.")));
            let kept = core.link.synced(|s| s.settings.get("mdblistKey").cloned());
            assert_eq!(kept, Some(json!("saved-key")), "a blank key must not overwrite the saved one");
        }
        let (code, v) = add(&core, json!({ "kind": "mdblist", "key": "  new-key  " }));
        assert_eq!((code, v["what"].as_str()), (200, Some("mdblist")));
        assert_eq!(core.link.synced(|s| s.settings.get("mdblistKey").cloned()), Some(json!("new-key")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A failed phone-form add hands on core's own reason: without a code when core gave none, so the reason is not replaced.
    #[test]
    fn a_failed_phone_form_add_keeps_its_reason_without_a_false_code() {
        let dir = std::env::temp_dir().join(format!("jasktv-phone-reason-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = Arc::new(test_core(&dir));
        let weak = Arc::downgrade(&core);
        let form = PhoneForm(Mutex::new(open(weak.clone(), "127.0.0.1".into(), "m3u".into())));
        let at = form.action(&weak, "m3u").1["address"].as_str().unwrap().to_string();
        let post = |body: Value| -> (u16, Value) {
            match ureq::post(&at).send_string(&body.to_string()) {
                Ok(r) => (r.status(), serde_json::from_str(&r.into_string().unwrap()).unwrap()),
                Err(ureq::Error::Status(status, r)) => (status, serde_json::from_str(&r.into_string().unwrap()).unwrap()),
                Err(e) => panic!("POST failed: {e}"),
            }
        };
        let (status, v) = post(json!({ "kind": "m3u", "url": "" }));
        assert_eq!((status, v["error"].as_str(), v.get("code")), (400, Some("Enter the playlist address"), None));
        let (status, v) = post(json!({ "kind": "mdblist", "key": "" }));
        assert_eq!((status, v["error"].as_str(), v["code"].as_str()), (400, Some("Paste your MDBList key."), Some(messages::PHONE_FORM_MDBLIST_KEY)));
        let fallback = failed(&json!({}));
        assert_eq!((fallback["error"].as_str(), fallback["code"].as_str()), (Some("That didn’t work. Try again."), Some(messages::PHONE_FORM_FAILED)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
