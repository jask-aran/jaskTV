//! Filling in a source on a phone, for a TV: while the form is on the TV's screen it shows a code to scan, which opens a page
//! of this core's with the same form. No account and no app are needed, only the same home network.
//!
//! The page has a server of its own, open only while the form is, at an address nobody can guess. All it can do is add one
//! source, and it shows nothing of what is here.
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

struct Open { server: Arc<Server>, shut: Arc<AtomicBool>, address: String, added: Arc<Mutex<Option<Value>>> }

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
                if at.as_ref().is_none_or(|o| o.shut.load(Ordering::Acquire) && o.added.lock().unwrap().is_none()) { *at = open(core.clone(), crate::lan_ip()); }
                if at.is_none() { return (500, json!({ "error": "This TV couldn’t open its page." })); }
            }
        }
        let Some(o) = at.as_ref() else { return (200, json!({ "open": false })) };
        // The part after # tells the page which form to begin with.
        (200, json!({ "open": true, "address": o.address, "qr": qr(&format!("{}#{action}", o.address)), "added": *o.added.lock().unwrap() }))
    }
}

fn qr(text: &str) -> Vec<String> {
    let Ok(q) = qrcode::QrCode::new(text.as_bytes()) else { return Vec::new() };
    q.to_colors().chunks(q.width()).map(|r| r.iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect()).collect()
}

fn open(core: Weak<Core>, here: String) -> Option<Open> {
    let server = Arc::new(Server::http("0.0.0.0:0").ok()?);
    let port = server.server_addr().to_ip()?.port();
    let path = format!("/{}", jasktv_engine::crypto::random_secret(16));
    let (shut, added) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
    let address = format!("http://{here}:{port}{path}");
    let (s, over, done) = (server.clone(), shut.clone(), added.clone());
    std::thread::Builder::new().name("phone-form".into()).spawn(move || {
        let until = Instant::now() + LONGEST;
        while !over.load(Ordering::Acquire) && Instant::now() < until {
            let Ok(Some(request)) = s.recv_timeout(Duration::from_millis(500)) else { continue };
            // One source, and the page has done what it's for.
            if let Some(v) = answer(&core, request, &path) { *done.lock().unwrap() = Some(v); break; }
        }
        over.store(true, Ordering::Release);
    }).ok()?;
    Some(Open { server, shut, address, added })
}

/// Answers one request. What was added, when that is what it did.
fn answer(core: &Weak<Core>, mut request: Request, path: &str) -> Option<Value> {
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
            let (code, v) = match (sent, core.upgrade()) { (Some(v), Some(core)) => add(&core, v), _ => (400, json!({ "error": "That didn’t arrive. Try again." })) };
            let ok = code == 200 && v["error"].is_null();
            let said = if ok { json!({ "ok": true }) } else { json!({ "error": v["error"].as_str().unwrap_or("That didn’t work. Try again.") }) };
            say(request, if ok { 200 } else { 400 }, "application/json", said.to_string());
            ok.then_some(v)
        }
        _ => { say(request, 405, "text/plain", String::new()); None }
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
                return match (key.is_empty(), core.link.put_record("st", "mdblistKey", json!(key))) {
                    (true, _) => (400, json!({ "error": "Paste your MDBList key." })),
                    (false, Ok(())) => (200, json!({ "what": "mdblist" })),
                    (false, Err(e)) => (400, json!({ "error": e })),
                };
            }
            return (400, json!({ "error": "That didn’t arrive. Try again." }));
        }
    };
    let what = match kind.as_str() { "addon" | "jellyfin" | "emby" | "silo" | "plex" => kind.as_str(), _ => "playlist" };
    if code == 200 && out["error"].is_null() { out = json!({ "what": what, "uid": out["uid"] }); }
    (code, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page is only at its own address, adds nothing it can't read, and is gone when the form closes.
    #[test]
    fn the_page_is_there_only_while_the_form_is() {
        let form = PhoneForm(Mutex::new(open(Weak::new(), "127.0.0.1".into())));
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
}
