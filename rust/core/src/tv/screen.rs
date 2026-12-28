//! A browser as a TV receiver: whoever on the home network opens this app's page (`screen.html`) is a row among the devices
//! for as long as the page is open, and plays what is sent there. The page says how it is a few times a second and hears
//! what is wanted of it. To `play()` it speaks as a Chromecast does, and it plays with the player that one has (shaka.js).
use super::castv2::{Said, MEDIA, RECEIVER};
use super::{Found, PLAYER};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

/// Shaka Player, as published (Apache 2.0). No phone or TV of ours offers the page yet, and it is large.
#[cfg(not(target_os = "android"))]
const PLAYS: &[u8] = include_bytes!("shaka.js");
#[cfg(target_os = "android")]
const PLAYS: &[u8] = b"";

/// Where the page is, or at one of the next when another program is there.
const PORT: u16 = 5180;
/// A page that says nothing for so long isn't open any more. With a film on it, it may only be slow.
const GONE: Duration = Duration::from_secs(6);
const SILENT: Duration = Duration::from_secs(20);
const MOST: usize = 12;

#[derive(Clone, Default)]
struct Want { id: u64, url: String, at: f64, goal: u64, paused: bool, words: bool }

struct Screen {
    name: &'static str,
    from: IpAddr,
    /// This device's address as the page knows it, which the film is then fetched from.
    here: IpAddr,
    heard: Instant,
    want: Option<Want>,
    volume: f64,
    says: VecDeque<Said>,
}

#[derive(Default)]
pub(crate) struct Screens { all: Mutex<HashMap<String, Screen>>, port: OnceLock<u16>, last: std::sync::atomic::AtomicU64 }

fn said(about: &str, what: Value) -> Said {
    Said { from: "screen".into(), about: about.into(), what }
}

/// What to call whoever opened the page, by what their browser says it is.
fn named(agent: &str) -> &'static str {
    let has = |s: &str| agent.contains(s);
    match () {
        _ if has("AFT") => "Fire TV browser",
        _ if has("Tizen") || has("SMART-TV") => "Samsung TV browser",
        _ if has("Web0S") || has("webOS") => "LG TV browser",
        _ if has("PlayStation") => "PlayStation browser",
        _ if has("Xbox") => "Xbox browser",
        _ if has("iPhone") => "iPhone browser",
        _ if has("iPad") => "iPad browser",
        _ if has("Android") && has("Mobile") => "Android phone browser",
        _ if has("Android") => "Android browser",
        _ if has("CrOS") => "Chromebook browser",
        _ if has("Windows") => "Windows PC browser",
        _ if has("Mac OS X") => "Mac browser",
        _ if has("Linux") => "Linux PC browser",
        _ => "Browser",
    }
}

impl Screens {
    pub fn start(self: &Arc<Self>) {
        let Some((server, port)) = (PORT..PORT + 6).find_map(|p| Some((Arc::new(Server::http(("0.0.0.0", p)).ok()?), p))) else { return };
        let _ = self.port.set(port);
        for _ in 0..2 {
            let (screens, server) = (self.clone(), server.clone());
            std::thread::spawn(move || {
                while let Ok(request) = server.recv() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| screens.answer(request)));
                }
            });
        }
    }

    pub fn port(&self) -> Option<u16> {
        self.port.get().copied()
    }

    fn answer(&self, mut request: Request) {
        let header = |r: &Request, k: &'static str| r.headers().iter().find(|h| h.field.equiv(k)).map(|h| h.value.as_str().to_string()).unwrap_or_default();
        // By its number alone: a name could be somebody else's page, made to point here.
        let host = header(&request, "Host");
        let here = host.rsplit_once(':').map_or(host.as_str(), |h| h.0).replace("localhost", "127.0.0.1").parse::<IpAddr>().ok();
        let (status, kind, body): (u16, &str, Vec<u8>) = match (here, request.method(), request.url()) {
            (Some(_), Method::Get, "/") => (200, "text/html; charset=utf-8", include_bytes!("screen.html").to_vec()),
            (Some(_), Method::Get, "/shaka.js") => (200, "text/javascript; charset=utf-8", PLAYS.to_vec()),
            (Some(here), Method::Post, "/now") => {
                let (agent, from) = (header(&request, "User-Agent"), request.remote_addr().map(|a| a.ip()));
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 4096), &mut body);
                match (serde_json::from_str(&body).ok(), from) {
                    (Some(v), Some(from)) => match self.came(&v, named(&agent), from, here) {
                        Some(want) => (200, "application/json", want.to_string().into_bytes()),
                        None => (400, "text/plain", vec![]),
                    },
                    _ => (400, "text/plain", vec![]),
                }
            }
            _ => (404, "text/plain", vec![]),
        };
        let mut reply = Response::from_data(body).with_status_code(status);
        for (k, v) in [("Content-Type", kind), ("Cache-Control", "no-store"), ("X-Content-Type-Options", "nosniff"), ("X-Frame-Options", "DENY")] {
            if let Ok(h) = Header::from_bytes(k, v) { reply.add_header(h); }
        }
        let _ = request.respond(reply);
    }

    /// The page `v["me"]` says how it is, and hears what it should play.
    fn came(&self, v: &Value, name: &'static str, from: IpAddr, here: IpAddr) -> Option<Value> {
        let me = v["me"].as_str().filter(|m| (12..=40).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_alphanumeric()))?;
        let mut all = self.all.lock().unwrap();
        all.retain(|id, s| id == me || s.heard.elapsed() < if s.want.is_some() { SILENT } else { GONE });
        if !all.contains_key(me) && all.len() >= MOST {
            return None;
        }
        let s = all.entry(me.into()).or_insert_with(|| Screen { name, from, here, heard: Instant::now(), want: None, volume: 1.0, says: VecDeque::new() });
        (s.heard, s.from, s.here) = (Instant::now(), from, here);
        let Some(w) = s.want.clone() else { return Some(json!({ "id": 0 })) };
        // What it says of an earlier film, or from before it was sent elsewhere in this one, is out of date.
        if v["id"].as_u64() == Some(w.id) && v["goal"].as_u64() == Some(w.goal) {
            let status = |how: &str, why: Option<&str>| {
                let tracks = if v["texts"].as_u64().unwrap_or(0) > 0 { json!([{ "trackId": 1, "type": "TEXT" }]) } else { json!([]) };
                said(MEDIA, json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": w.id, "playerState": how, "idleReason": why, "currentTime": v["at"], "media": { "contentId": w.url, "tracks": tracks } }] }))
            };
            let new = match v["how"].as_str().unwrap_or("") {
                "PLAYING" if w.paused => Some(status("PAUSED", None)),
                how @ ("PLAYING" | "PAUSED" | "BUFFERING") => Some(status(how, None)),
                "FINISHED" => Some(status("IDLE", Some("FINISHED"))),
                "ERROR" => {
                    eprintln!("tv: the browser: {}", v["error"].as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(80).collect::<String>());
                    if v["began"] == true { Some(status("IDLE", Some("ERROR"))) } else { Some(said(MEDIA, json!({ "type": "LOAD_FAILED", "requestId": 3 }))) }
                }
                _ => None,
            };
            // Only the newest matters, when nobody has heard the last one yet.
            if let Some(new) = new {
                s.says.retain(|o| o.what["type"] != "MEDIA_STATUS");
                s.says.push_back(new);
            }
        }
        Some(json!({ "id": w.id, "url": w.url, "at": w.at, "goal": w.goal, "paused": w.paused, "words": w.words, "volume": s.volume }))
    }

    pub fn found(&self) -> Vec<(String, Found)> {
        self.all.lock().unwrap().iter().filter(|(_, s)| s.want.is_some() || s.heard.elapsed() < GONE)
            .map(|(id, s)| (id.clone(), Found { name: s.name.into(), model: s.from.to_string(), at: None })).collect()
    }

    pub fn open(self: &Arc<Self>, id: &str) -> std::io::Result<Line> {
        let mut all = self.all.lock().unwrap();
        let s = all.get_mut(id).filter(|s| s.heard.elapsed() < GONE).ok_or(ErrorKind::NotFound)?;
        s.says.clear();
        Ok(Line { screens: self.clone(), id: id.into(), here: s.here, mine: 0 })
    }
}

/// To one of the pages, in the words of a Chromecast.
pub(crate) struct Line { screens: Arc<Screens>, id: String, pub here: IpAddr, mine: u64 }

impl Line {
    pub fn say(&mut self, about: &str, what: &Value) -> std::io::Result<()> {
        let mut all = self.screens.all.lock().unwrap();
        let s = all.get_mut(&self.id).ok_or(ErrorKind::NotFound)?;
        let kind = what["type"].as_str().unwrap_or("");
        match kind {
            "LOAD" => {
                self.mine = self.screens.last.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                s.want = Some(Want { id: self.mine, url: what["media"]["contentId"].as_str().unwrap_or("").into(), at: what["currentTime"].as_f64().unwrap_or(0.0), ..Want::default() });
            }
            "STOP" => s.want = None,
            "SET_VOLUME" => s.volume = what["volume"]["level"].as_f64().unwrap_or(s.volume).clamp(0.0, 1.0),
            _ => if let Some(w) = s.want.as_mut().filter(|w| w.id == self.mine) {
                match kind {
                    "PLAY" | "PAUSE" => w.paused = kind == "PAUSE",
                    "SEEK" => (w.at, w.goal) = (what["currentTime"].as_f64().unwrap_or(w.at), w.goal + 1),
                    "EDIT_TRACKS_INFO" => w.words = true,
                    _ => {}
                }
            },
        }
        if about == RECEIVER {
            let volume = s.volume;
            s.says.push_back(said(RECEIVER, json!({ "type": "RECEIVER_STATUS", "status": { "volume": { "level": volume }, "applications": [{ "appId": PLAYER, "sessionId": "screen", "transportId": "screen" }] } })));
        }
        Ok(())
    }

    pub fn hear(&mut self, most: Duration) -> std::io::Result<Option<Said>> {
        let until = Instant::now() + most;
        loop {
            {
                let mut all = self.screens.all.lock().unwrap();
                let s = all.get_mut(&self.id).ok_or(ErrorKind::UnexpectedEof)?;
                if let Some(said) = s.says.pop_front() {
                    return Ok(Some(said));
                }
                if s.heard.elapsed() > SILENT {
                    return Err(ErrorKind::TimedOut.into());
                }
            }
            if Instant::now() >= until {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        if let Some(s) = self.screens.all.lock().unwrap().get_mut(&self.id) {
            if s.want.as_ref().is_some_and(|w| w.id == self.mine) { s.want = None; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_a_tv_while_it_is_open() {
        let screens = Arc::new(Screens::default());
        let ip: IpAddr = "192.168.1.5".parse().unwrap();
        let page = |v: Value| screens.came(&v, "Browser", ip, ip);
        assert!(page(json!({ "me": "<b>short</b>" })).is_none(), "only letters and digits");
        assert_eq!(page(json!({ "me": "abcdefghijkl" })).unwrap()["id"], 0);
        assert_eq!(screens.found().len(), 1);
        let mut line = screens.open("abcdefghijkl").unwrap();
        line.say(MEDIA, &json!({ "type": "LOAD", "currentTime": 12.0, "media": { "contentId": "http://x/tv.m3u8" } })).unwrap();
        let want = page(json!({ "me": "abcdefghijkl" })).unwrap();
        assert_eq!((want["id"].as_u64(), want["at"].as_f64()), (Some(1), Some(12.0)));
        page(json!({ "me": "abcdefghijkl", "id": 1, "goal": 0, "how": "PLAYING", "at": 12.5 }));
        assert_eq!(line.hear(Duration::ZERO).unwrap().unwrap().what["status"][0]["playerState"], "PLAYING");
        line.say(MEDIA, &json!({ "type": "SEEK", "currentTime": 40.0 })).unwrap();
        page(json!({ "me": "abcdefghijkl", "id": 1, "goal": 0, "how": "PLAYING", "at": 13.0 }));
        assert!(line.hear(Duration::ZERO).unwrap().is_none(), "it hasn't heard of the jump yet");
        drop(line);
        assert_eq!(page(json!({ "me": "abcdefghijkl" })).unwrap()["id"], 0, "nothing stays there");
    }
}
