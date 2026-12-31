//! TV receivers: Chromecasts, and TVs that take a film as one does. They have no zedTV of their own, so this device opens
//! the film, makes it ready part by part (`film.rs`), and the TV fetches it from here (`door.rs`). "Cast" alone means what it
//! did before, sending a title to another zedTV device; both are asked for in the same way, by a command to a device.
mod bytes;
mod castv2;
mod door;
mod film;
mod mkv;
mod mp4;
mod screen;
mod sound;

use crate::Core;
use crate::api::gate::{GATE, TvPlay};
use bytes::{Bytes, Place};
use castv2::{Said, CONNECTION, MEDIA, RECEIVER};
use door::Door;
use film::{Choice, Film};
use serde_json::{json, Value};
pub use bytes::Reader;
pub use sound::Maker;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Trouble {
    /// The source doesn't answer.
    Away,
    /// It is of a kind that can't go to a TV, and why.
    Format(&'static str),
    Sound,
}

/// How a TV receiver's id begins, among the ids of devices.
const ID: &str = "cast:";
/// Google's own player for whatever has no app of its own there.
const PLAYER: &str = "CC1AD845";

#[derive(Clone)]
struct Found {
    name: String,
    model: String,
    /// None: a browser that has this app's page open.
    at: Option<SocketAddr>,
}

/// To a TV receiver, whichever kind it is.
enum Line { Cast(castv2::Line), Screen(screen::Line) }

impl Line {
    fn here(&self) -> std::net::IpAddr {
        match self { Line::Cast(l) => l.here, Line::Screen(l) => l.here }
    }
    fn say(&mut self, to: &str, about: &str, what: &Value) -> std::io::Result<()> {
        match self { Line::Cast(l) => l.say(to, about, what), Line::Screen(l) => l.say(about, what) }
    }
    fn hear(&mut self, most: Duration) -> std::io::Result<Option<Said>> {
        match self { Line::Cast(l) => l.hear(most), Line::Screen(l) => l.hear(most) }
    }
}

#[derive(Default)]
pub(crate) struct Receivers {
    core: OnceLock<Weak<Core>>,
    found: Arc<Mutex<HashMap<String, Found>>>,
    looking: OnceLock<()>,
    screens: Arc<screen::Screens>,
    /// The film on a TV: one at a time.
    now: Mutex<Option<Session>>,
}

struct Session { id: String, orders: Sender<Order>, state: Arc<Mutex<State>>, thread: std::thread::JoinHandle<()> }

enum Order {
    Toggle, Pause, Seek { by: bool, ms: i64 }, Volume(f64), Stop, Released,
    /// Another film takes its place on the same TV, whose player stays open for it.
    Leave,
}

#[derive(Clone, Default)]
struct State {
    title: String,
    key: String,
    generation: String,
    ready: bool,
    item: Value,
    /// "loading", "playing", "paused", "ended", "stopped" or "failed".
    how: &'static str,
    ms: i64,
    at: i64,
    length: i64,
    why: String,
}

impl State {
    fn ms_now(&self) -> i64 {
        if self.how == "playing" { (self.ms + crate::link::now_ms() - self.at).min(self.length.max(self.ms)) } else { self.ms }
    }
    fn is_there(&self) -> bool { matches!(self.how, "loading" | "playing" | "paused") }
}

static MAKER: OnceLock<Arc<dyn Maker>> = OnceLock::new();

/// What makes sound into AAC in an app, which has no FFmpeg as a program.
pub fn set_sound_maker(maker: impl Maker + 'static) {
    let _ = MAKER.set(Arc::new(maker));
}

pub(crate) fn same_language(a: &str, b: &str) -> bool {
    let short = |s: &str| {
        let s = s.split('-').next().unwrap_or("").to_lowercase();
        match s.as_str() {
            "eng" => "en", "jpn" => "ja", "fre" | "fra" => "fr", "ger" | "deu" => "de", "spa" => "es", "ita" => "it", "kor" => "ko", "chi" | "zho" => "zh",
            "hin" => "hi", "pan" => "pa", "por" => "pt", "rus" => "ru", "dut" | "nld" => "nl", "tam" => "ta", "tel" => "te", "ara" => "ar",
            s => s,
        }.to_string()
    };
    short(a) == short(b)
}

static SCREENS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PAGE: OnceLock<u16> = OnceLock::new();

/// Said before core starts, by an app in which a browser on the home network may be a screen.
pub fn offer_screens() {
    SCREENS.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Where such a browser finds the page, if it is offered.
pub fn screen_page() -> Option<String> {
    PAGE.get().map(|port| format!("http://{}:{port}", crate::lan_ip()))
}

/// Before the id of a screen that is the home server's: what is meant for it goes there.
pub(crate) const VIA: &str = "via:";

/// When the account server was last told of this computer's page: its short address leads here for two hours after.
static ADDRESS: Mutex<Option<Instant>> = Mutex::new(None);

/// Keeps the short address leading here, whoever wants to open it and whenever.
fn keep_the_address(core: &Arc<Core>) {
    let core = Arc::downgrade(core);
    let _ = std::thread::Builder::new().name("core-screen-address".into()).spawn(move || loop {
        let Some(core) = core.upgrade() else { return };
        let told = core.link.has_account() && core.link.screen_link().is_ok();
        if told { *ADDRESS.lock().unwrap() = Some(Instant::now()); }
        drop(core);
        std::thread::sleep(Duration::from_secs(if told { 3600 } else { 60 }));
    });
}

/// The home server's page and the screens on it, for a device that has none of its own. As last heard: it is asked again
/// in the background.
pub(crate) fn of_the_server(core: &Core) -> Value {
    static HEARD: Mutex<Option<(Instant, Value)>> = Mutex::new(None);
    static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
    if !core.link.in_app() || screen_page().is_some() { return Value::Null; }
    let due = { let mut at = ASKED.lock().unwrap(); let due = at.is_none_or(|t| t.elapsed() > Duration::from_secs(2)); if due { *at = Some(Instant::now()); } due };
    if let Some(core) = core.tv.core.get().and_then(Weak::upgrade).filter(|core| due && crate::logins::reachable(core)) {
        std::thread::spawn(move || {
            let got = crate::logins::fetch(&core, "/api/screens", Duration::from_secs(4)).and_then(|g| serde_json::from_slice::<Value>(&g.body).ok());
            if let Some(mut v) = got.filter(|v| v["page"].is_string()) {
                for r in v["rows"].as_array_mut().into_iter().flatten() { r["id"] = json!(format!("{VIA}{}", r["id"].as_str().unwrap_or(""))); }
                *HEARD.lock().unwrap() = Some((Instant::now(), v));
            }
        });
    }
    HEARD.lock().unwrap().as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(30)).map_or(Value::Null, |(_, v)| v.clone())
}

pub(crate) fn start(core: &Arc<Core>) {
    let _ = core.tv.core.set(Arc::downgrade(core));
    if SCREENS.load(std::sync::atomic::Ordering::Relaxed) || cfg!(debug_assertions) && std::env::var_os("JASKTV_SCREENS").is_some() {
        core.tv.screens.start();
        if let Some(port) = core.tv.screens.port() { let _ = PAGE.set(port); keep_the_address(core); }
    }
}

impl Receivers {
    /// Looks for them from the first time somebody wants to see them.
    fn look(&self) {
        self.looking.get_or_init(|| {
            let found = self.found.clone();
            std::thread::spawn(move || {
                let Ok(daemon) = mdns_sd::ServiceDaemon::new() else { return };
                let Ok(rx) = daemon.browse("_googlecast._tcp.local.") else { return };
                while let Ok(event) = rx.recv() {
                    match event {
                        mdns_sd::ServiceEvent::ServiceResolved(info) => {
                            let said = |k: &str| info.get_property_val_str(k).unwrap_or("").to_string();
                            // Bit 0 of what it can do is a picture: speakers and groups of them have none.
                            let sees = said("ca").parse::<u64>().map_or(true, |c| c & 1 == 1);
                            let ip = info.get_addresses().iter().filter(|a| a.is_ipv4()).min().copied();
                            if let (true, Some(ip)) = (sees, ip) {
                                let (id, name) = (said("id"), said("fn"));
                                let id = if id.is_empty() { info.get_fullname().to_string() } else { id };
                                let name = if name.is_empty() { "TV".into() } else { name.chars().filter(|c| !c.is_control()).take(60).collect() };
                                found.lock().unwrap().insert(id, Found { name, model: said("md"), at: Some(SocketAddr::new(ip, info.get_port())) });
                            }
                        }
                        mdns_sd::ServiceEvent::ServiceRemoved(_, name) => found.lock().unwrap().retain(|id, _| !name.contains(id.as_str())),
                        _ => {}
                    }
                }
            });
        });
        // One for trials, at an address on this machine: nobody finds that by itself.
        if let Some(at) = std::env::var("JASKTV_TRY_RECEIVER").ok().and_then(|a| a.parse().ok()) {
            self.found.lock().unwrap().insert("trial".into(), Found { name: "Trial TV".into(), model: "Chromecast".into(), at: Some(at) });
        }
    }

    fn all(&self) -> Vec<(String, Found)> {
        let mut all: Vec<_> = self.found.lock().unwrap().iter().map(|(id, f)| (id.clone(), f.clone())).collect();
        all.extend(self.screens.found());
        all
    }

    /// This computer's page, whether the short address leads to it, and the browsers that opened it.
    pub fn shared(&self) -> Value {
        let short = ADDRESS.lock().unwrap().is_some_and(|at| at.elapsed() < Duration::from_secs(2 * 3600));
        let rows: Vec<Value> = self.rows().into_iter().filter(|r| r["browser"] == true).collect();
        json!({ "page": screen_page(), "short": short, "rows": rows })
    }

    /// The TV receivers as rows of the devices list.
    pub fn rows(&self) -> Vec<Value> {
        self.look();
        let now = self.now.lock().unwrap().as_ref().map(|s| (s.id.clone(), s.state.lock().unwrap().clone()));
        let mut rows: Vec<Value> = self.all().into_iter().map(|(id, f)| {
            let id = format!("{ID}{id}");
            let s = now.as_ref().filter(|n| n.0 == id).map(|n| &n.1);
            let presence = s.filter(|s| s.is_there()).map(|s| json!({
                "title": s.title, "playing": s.how == "playing", "positionMs": s.ms_now(), "durationMs": s.length, "at": crate::link::now_ms(), "item": s.item, "key": s.key,
                "detail": "", "starting": s.how == "loading", "generation": s.generation, "ready": s.ready,
            }));
            json!({ "id": id, "name": f.name, "kind": "tv", "platform": if f.model.is_empty() { "Chromecast" } else { &f.model }, "browser": f.at.is_none(), "receiver": true, "near": true,
                "presence": presence, "problem": s.filter(|s| s.how == "failed").map(|s| &s.why) })
        }).collect();
        rows.sort_by_key(|r| r["name"].as_str().map(str::to_lowercase));
        rows
    }

    /// Whether `id` is one of these. Then the command is for here, and this is what came of it.
    pub fn command(&self, id: &str, c: &Value) -> Option<(u16, Value)> {
        let short = id.strip_prefix(ID)?;
        let ms = c["ms"].as_i64().unwrap_or(0);
        let order = match c["type"].as_str().unwrap_or("") {
            "cast" => {
                return Some(match self.send(id, short, c) {
                    Ok(generation) => (200, json!({ "sent": true, "starting": true, "generation": generation })),
                    Err(why) => (200, json!({ "sent": false, "error": why })),
                })
            }
            "released" => {
                let now = self.now.lock().unwrap();
                let sent = now.as_ref().filter(|s| s.id == id).is_some_and(|s| {
                    let mut state = s.state.lock().unwrap();
                    if !state.ready || c["generation"].as_str() != Some(state.generation.as_str()) || c["key"].as_str() != Some(state.key.as_str()) { return false; }
                    state.ready = false;
                    s.orders.send(Order::Released).is_ok()
                });
                return Some((200, json!({ "sent": sent })));
            }
            "playPause" => Order::Toggle,
            "pause" => Order::Pause,
            "seek" => Order::Seek { by: true, ms },
            "seekTo" => Order::Seek { by: false, ms },
            "volume" => Order::Volume(if ms < 0 { -0.05 } else { 0.05 }),
            "stop" => Order::Stop,
            "release" => {
                let now = self.now.lock().unwrap();
                let right = now.as_ref().filter(|s| s.id == id).is_some_and(|s| {
                    let state = s.state.lock().unwrap();
                    c["key"].as_str() == Some(state.key.as_str()) && c["generation"].as_str() == Some(state.generation.as_str())
                });
                if !right { return Some((200, json!({ "sent": false, "error": "Nothing plays there." }))); }
                Order::Stop
            }
            // It has no app of ours on it that arrows could move about in.
            _ => return Some((200, json!({ "sent": false, "error": "There’s no zedTV on this TV for that." }))),
        };
        let sent = self.now.lock().unwrap().as_ref().is_some_and(|s| s.id == id && s.orders.send(order).is_ok());
        Some(if sent { (200, json!({ "sent": true })) } else { (200, json!({ "sent": false, "error": "Nothing plays there." })) })
    }

    fn send(&self, id: &str, short: &str, c: &Value) -> Result<String, String> {
        self.look();
        let tv = self.all().into_iter().find(|(id, _)| id == short).map(|(_, f)| f).ok_or("That TV isn’t on this Wi-Fi any more.")?;
        let item = &c["cast"];
        let key = c["key"].as_str().map(str::to_string).or_else(|| serde_json::from_value::<crate::CastItem>(item.clone()).ok()?.media_key()).ok_or("That can’t be played on a TV.")?;
        if key.starts_with("live|") || key.starts_with("past|") {
            return Err("Live TV can’t go to this TV yet.".into());
        }
        let core = self.core.get().and_then(Weak::upgrade).ok_or("The app is closing.")?;
        let handoff = if c["handoff"] == true {
            if !core.api.known_key(&core, &key) { return Err("That title can’t be opened right now.".into()); }
            let login = core.api.login_of_key(&core, &key).ok_or("That film isn’t on a playlist here.")?;
            Some(GATE.local_for_tv(&login, &key, core.provider.streams_allowed(&login)).ok_or("The player here can’t hand over that stream.")?)
        } else { None };
        let generation = jasktv_engine::random_hex(16);
        // Whether it is there at all is known at once. What it makes of the film comes later, in its row.
        let line = match tv.at {
            Some(at) => castv2::Line::open(at).map(Line::Cast),
            None => self.screens.open(short).map(Line::Screen),
        }.map_err(|_| format!("{} doesn’t answer. Is it on?", tv.name))?;
        let number = |k: &str| c[k].as_u64().map(|n| n as usize);
        let choice = Choice { sound: number("sound"), language: c["language"].as_str().unwrap_or("").into(), words: number("words") };
        let state = Arc::new(Mutex::new(State { generation: generation.clone(), key: key.clone(), title: item["title"].as_str().unwrap_or("").into(), item: item.clone(), how: "loading", ms: item["positionMs"].as_i64().unwrap_or(0).max(0), length: item["durationMs"].as_i64().unwrap_or(0), ..State::default() }));
        let (orders, rx) = std::sync::mpsc::channel();
        let mut now = self.now.lock().unwrap();
        let before = now.take();
        if let Some(b) = &before {
            let _ = b.orders.send(if b.id == id { Order::Leave } else { Order::Stop });
        }
        let shown = state.clone();
        *ORDERS.lock().unwrap() = Some(orders.clone());
        let thread = std::thread::spawn(move || {
            // It lets go of its source first: the playlist may allow one stream.
            if let Some(b) = before {
                let _ = b.thread.join();
            }
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(&core, line, &tv.name, &key, &choice, &state, &rx, handoff)));
            let ended = run.unwrap_or_else(|_| Err("Something went wrong here.".into()));
            let mut s = state.lock().unwrap();
            s.ms = s.ms_now();
            s.ready = false;
            (s.how, s.why) = match ended { Ok(how) => (how, String::new()), Err(why) => { eprintln!("tv: {why}"); ("failed", why) } };
        });
        *now = Some(Session { id: id.into(), orders, state: shown, thread });
        Ok(generation)
    }
}

/// A film on its way to a TV receiver, as the app shows it outside its own window.
pub struct Feeding<'a> { pub title: &'a str, pub tv: &'a str, pub playing: bool }

type Find = Box<dyn Fn(&str) -> Option<Arc<dyn Reader>> + Send + Sync>;
static READERS: OnceLock<Find> = OnceLock::new();

/// `find` gives what the app's player still has open of the film with a media key, when it has just handed that over.
pub fn on_film(find: impl Fn(&str) -> Option<Arc<dyn Reader>> + Send + Sync + 'static) { let _ = READERS.set(Box::new(find)); }

/// What the app's own player has open of the film with this media key: the one connection a one-stream provider allows.
/// Whatever else reads that film (a TV, the relay) takes it from here and never opens the provider's address itself.
pub(crate) fn held(key: &str) -> Option<Arc<dyn Reader>> { READERS.get().and_then(|find| find(key)) }

/// A film cut for the relay (rooms/relay): from a file here, or else from what the app's player holds of `key`. Plain
/// words when it can't be had.
pub(crate) fn cut_for_relay(file: Option<std::path::PathBuf>, key: &str) -> Result<Arc<dyn crate::rooms::relay::Material>, String> {
    let place = match file {
        Some(p) => Place::File(p),
        None => Place::Held(held(key).ok_or("The provider allows one stream and this app isn't reading this title now. Play it here first, then turn sending on.")?),
    };
    let maker = MAKER.get().cloned().unwrap_or_else(|| Arc::new(sound::Program));
    match Bytes::open(place).and_then(|b| Film::open(b, &Choice::default(), maker)) {
        Ok(film) => Ok(Arc::new(Cut(film))),
        Err(Trouble::Away) => Err("The source didn’t answer.".into()),
        Err(Trouble::Format(why)) => Err(format!("This copy can’t be sent: {why}.")),
        Err(Trouble::Sound) => Err("This device can’t make this film’s sound ready. Another copy may work.".into()),
    }
}

struct Cut(Film);

impl crate::rooms::relay::Material for Cut {
    fn opening(&self) -> Vec<u8> { self.0.opening() }
    fn count(&self) -> usize { self.0.count() }
    fn span_ms(&self, i: usize) -> (i64, i64) { self.0.span_ms(i) }
    fn part(&self, i: usize) -> Result<Arc<Vec<u8>>, String> { self.0.part(i).map_err(|_| "The source stopped answering.".to_string()) }
    fn codec(&self) -> String { self.0.codec_words() }
    fn shape(&self) -> (u32, u32) { self.0.shape() }
    fn bps(&self) -> u64 { self.0.average_bps() }
    fn duration_ms(&self) -> i64 { self.0.length_ns / 1_000_000 }
}

type Tell = Box<dyn Fn(Option<Feeding<'_>>) + Send + Sync>;
static TOLD: OnceLock<Tell> = OnceLock::new();
/// The orders of the film that is on a TV receiver now.
static ORDERS: Mutex<Option<Sender<Order>>> = Mutex::new(None);

/// `tell` hears when a TV receiver begins to be fed from here, pauses, goes on, and (None) is done. An app on a phone or TV
/// has to ask the system to be left running for as long.
pub fn on_feeding(tell: impl Fn(Option<Feeding<'_>>) + Send + Sync + 'static) {
    let _ = TOLD.set(Box::new(tell));
}

fn order(order: Order) {
    if let Some(to) = ORDERS.lock().unwrap().as_ref() { let _ = to.send(order); }
}

/// Pauses what is on a TV receiver, or lets it go on.
pub fn toggle_feeding() { order(Order::Toggle) }

/// Ends what is on a TV receiver.
pub fn stop_feeding() { order(Order::Stop) }

/// So long a TV may take to open its player, and then to begin the film.
const OPENS: Duration = Duration::from_secs(20);
const BEGINS: Duration = Duration::from_secs(45);

/// The film `key` on the TV, from beginning to end. How it ended, or why it didn't play.
fn play(core: &Arc<Core>, mut line: Line, tv: &str, key: &str, choice: &Choice, state: &Mutex<State>, orders: &Receiver<Order>, handoff: Option<u64>) -> Result<&'static str, String> {
    let gone = |_| "The TV doesn’t answer any more.".to_string();
    let mut awake = Awake::new(state.lock().unwrap().title.clone(), tv);
    line.say("receiver-0", CONNECTION, &json!({ "type": "CONNECT" })).map_err(gone)?;
    line.say("receiver-0", RECEIVER, &json!({ "type": "GET_STATUS", "requestId": 1 })).map_err(gone)?;
    let (mut asked, until) = (false, Instant::now() + OPENS);
    let mut volume = None::<f64>;
    let (session, app) = loop {
        if Instant::now() > until {
            return Err("The TV didn’t open its player.".into());
        }
        if orders.try_iter().any(|o| matches!(o, Order::Stop | Order::Leave)) {
            return Ok("stopped");
        }
        let Some(said) = line.hear(Duration::from_millis(300)).map_err(gone)? else { continue };
        match said.what["type"].as_str() {
            Some("LAUNCH_ERROR") => return Err("The TV wouldn’t open its player. Close what is on it, and try again.".into()),
            Some("RECEIVER_STATUS") => {
                volume = said.what["status"]["volume"]["level"].as_f64().or(volume);
                let ours = said.what["status"]["applications"].as_array().into_iter().flatten().find(|a| a["appId"] == PLAYER);
                if let (Some(s), Some(t)) = (ours.and_then(|a| a["sessionId"].as_str()), ours.and_then(|a| a["transportId"].as_str())) {
                    break (s.to_string(), t.to_string());
                }
                if !std::mem::replace(&mut asked, true) {
                    line.say("receiver-0", RECEIVER, &json!({ "type": "LAUNCH", "appId": PLAYER, "requestId": 2 })).map_err(gone)?;
                }
            }
            _ => {}
        }
    };
    line.say(&app, CONNECTION, &json!({ "type": "CONNECT" })).map_err(gone)?;
    if orders.try_iter().any(|o| matches!(o, Order::Stop | Order::Leave)) { return Ok("stopped"); }
    // The TV has a player. Only now ask the app to let go, and wait for its answer before opening the source.
    if handoff.is_some() && !wait_for_release(state, orders)? { return Ok("stopped"); }
    if orders.try_iter().any(|o| matches!(o, Order::Stop | Order::Leave)) { return Ok("stopped"); }
    let (tx, opened) = std::sync::mpsc::channel();
    let active = Arc::new(());
    {
        let (core, key, choice, from) = (core.clone(), key.to_string(), choice.clone(), state.lock().unwrap().ms);
        let active = Arc::downgrade(&active);
        std::thread::spawn(move || {
            let film = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| open(&core, &key, &choice, from, handoff, active)));
            let _ = tx.send(film.unwrap_or_else(|_| Err("Something went wrong here.".into())));
        });
    }
    let (film, _slot) = loop {
        if orders.try_iter().any(|o| matches!(o, Order::Stop | Order::Leave)) { return Ok("stopped"); }
        let close = match opened.try_recv() {
            Ok(Ok((film, slot))) => break (Arc::new(film), slot),
            Ok(Err(why)) => Err(why),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("Something went wrong here.".into()),
            Err(std::sync::mpsc::TryRecvError::Empty) => { line.hear(Duration::from_millis(100)).map_err(gone)?; continue }
        };
        let _ = line.say("receiver-0", RECEIVER, &json!({ "type": "STOP", "sessionId": session, "requestId": 9 }));
        return close;
    };
    let length = film.length_ns / 1_000_000;
    state.lock().unwrap().length = length;
    let door = Door::open(film.clone(), jasktv_engine::crypto::random_secret(16)).ok_or("This device couldn’t open a way in for the TV.")?;
    let address = door.address(line.here());
    let (title, from) = { let s = state.lock().unwrap(); (s.title.clone(), s.ms.min(length - 5000).max(0)) };
    let load = |from: i64, request: i64| json!({ "type": "LOAD", "requestId": request, "autoplay": true, "currentTime": from as f64 / 1000.0,
        "media": { "contentId": address, "contentUrl": address, "contentType": "application/vnd.apple.mpegurl", "streamType": "BUFFERED", "duration": length as f64 / 1000.0,
            "hlsSegmentFormat": "fmp4", "hlsVideoSegmentFormat": "fmp4", "metadata": { "metadataType": 0, "title": title } } });
    film.jumps();
    line.say(&app, MEDIA, &load(from, 3)).map_err(gone)?;

    let started = Instant::now();
    let (mut media, mut polled, mut saved, mut began, mut worded) = (None::<i64>, Instant::now(), Instant::now(), false, false);
    let mut request = 10;
    // When the TV gave up on a place in the film and was sent past it: only so often.
    let mut skipped = 0;
    // Where it is, for this account's other devices and the next time.
    let save = |last: bool| {
        let s = state.lock().unwrap();
        let v = json!({ "key": key, "p": s.ms_now(), "d": s.length, "final": last });
        drop(s);
        core.api.keep_position(core, &v);
    };
    loop {
        awake.shows(state.lock().unwrap().how != "paused");
        for order in orders.try_iter() {
            request += 1;
            let at = state.lock().unwrap().clone();
            let mut say = |to: &str, about: &str, mut v: Value| { v["requestId"] = json!(request); line.say(to, about, &v) };
            let sent = match (order, media) {
                (Order::Leave, _) => {
                    if began { save(true); }
                    return Ok("stopped");
                }
                (Order::Stop, _) => {
                    let _ = say("receiver-0", RECEIVER, json!({ "type": "STOP", "sessionId": session }));
                    if began { save(true); }
                    return Ok("stopped");
                }
                (Order::Volume(by), _) => match volume {
                    // Until it has said how loud it is, a little louder could be very loud.
                    Some(v) => { let to = (v + by).clamp(0.0, 1.0); volume = Some(to); say("receiver-0", RECEIVER, json!({ "type": "SET_VOLUME", "volume": { "level": to } })) }
                    None => Ok(()),
                },
                (Order::Released, _) | (_, None) => Ok(()),
                (Order::Toggle, Some(m)) => say(&app, MEDIA, json!({ "type": if at.how == "paused" { "PLAY" } else { "PAUSE" }, "mediaSessionId": m })),
                (Order::Pause, Some(m)) => say(&app, MEDIA, json!({ "type": "PAUSE", "mediaSessionId": m })),
                (Order::Seek { by, ms }, Some(m)) => {
                    let to = (if by { at.ms_now() + ms } else { ms }).clamp(0, (length - 1000).max(0));
                    let mut s = state.lock().unwrap();
                    (s.ms, s.at) = (to, crate::link::now_ms());
                    film.jumps();
                    say(&app, MEDIA, json!({ "type": "SEEK", "mediaSessionId": m, "currentTime": to as f64 / 1000.0 }))
                }
            };
            sent.map_err(gone)?;
        }
        if polled.elapsed() > Duration::from_secs(if began { 5 } else { 2 }) {
            polled = Instant::now();
            request += 1;
            line.say(&app, MEDIA, &json!({ "type": "GET_STATUS", "requestId": request })).map_err(gone)?;
        }
        if began && saved.elapsed() > Duration::from_secs(15) {
            saved = Instant::now();
            save(false);
            crate::skips::note_playback();
        }
        if !began && started.elapsed() > BEGINS {
            let _ = line.say("receiver-0", RECEIVER, &json!({ "type": "STOP", "sessionId": session, "requestId": 9 }));
            return Err(if door.was_visited() { "The TV took the film and didn’t start it." } else { "The TV can’t reach this device. A firewall may be in the way." }.into());
        }
        let Some(said) = line.hear(Duration::from_millis(200)).map_err(gone)? else { continue };
        match said.what["type"].as_str() {
            Some("RECEIVER_STATUS") => {
                let status = &said.what["status"];
                if let Some(v) = status["volume"]["level"].as_f64() { volume = Some(v); }
                // Somebody started something else there, or closed it with the TV's own remote.
                if !status["applications"].as_array().into_iter().flatten().any(|a| a["sessionId"] == session.as_str()) {
                    if began { save(true); }
                    return Ok("stopped");
                }
            }
            Some("LOAD_FAILED" | "LOAD_CANCELLED" | "INVALID_REQUEST") if !began && said.what["requestId"] == 3 => {
                let _ = line.say("receiver-0", RECEIVER, &json!({ "type": "STOP", "sessionId": session, "requestId": 9 }));
                return Err(if door.was_visited() { "The TV can’t play this copy. Another one may work." } else { "The TV can’t reach this device. A firewall may be in the way." }.into());
            }
            Some("CLOSE") if said.from == app => {
                if began { save(true); }
                return Ok("stopped");
            }
            Some("MEDIA_STATUS") => {
                let Some(m) = said.what["status"].get(0) else { continue };
                let ours = m["media"]["contentId"].as_str().is_none_or(|c| c == address);
                if !ours || media.is_none() && m["media"].is_null() {
                    continue;
                }
                media = m["mediaSessionId"].as_i64().or(media);
                let how = m["playerState"].as_str().unwrap_or("");
                if how == "IDLE" {
                    match m["idleReason"].as_str() {
                        Some("FINISHED") => { state.lock().unwrap().ms = length; save(true); return Ok("ended"); }
                        Some("ERROR") => {
                            let at = state.lock().unwrap().ms_now();
                            let Some(next) = film.next_part(at).filter(|_| began && skipped < 3) else {
                                if began { save(true); }
                                return Err("The TV can’t play this copy. Another one may work.".into());
                            };
                            eprintln!("tv: the TV gave up on a place in the film; it goes on after it");
                            skipped += 1;
                            request += 1;
                            { let mut s = state.lock().unwrap(); (s.how, s.ms) = ("loading", next); }
                            film.jumps();
                            line.say(&app, MEDIA, &load(next, request)).map_err(gone)?;
                            media = None;
                            worded = false;
                            continue;
                        }
                        Some("CANCELLED" | "INTERRUPTED") => { if began { save(true); } return Ok("stopped"); }
                        _ => continue,
                    }
                }
                began |= how == "PLAYING" || how == "PAUSED";
                let mut s = state.lock().unwrap();
                if let Some(t) = m["currentTime"].as_f64().filter(|_| began) {
                    (s.ms, s.at) = ((t * 1000.0) as i64, crate::link::now_ms());
                }
                s.how = match how { "PLAYING" => "playing", "PAUSED" => "paused", _ if began => "paused", _ => "loading" };
                drop(s);
                // The subtitles are in the list, but it shows none until it is told which.
                if choice.words.is_some() && !worded {
                    let words = m["media"]["tracks"].as_array().into_iter().flatten().find(|t| t["type"] == "TEXT").and_then(|t| t["trackId"].as_i64());
                    if let (Some(t), Some(m)) = (words, media) {
                        worded = true;
                        request += 1;
                        line.say(&app, MEDIA, &json!({ "type": "EDIT_TRACKS_INFO", "requestId": request, "mediaSessionId": m, "activeTrackIds": [t],
                            "textTrackStyle": { "backgroundColor": "#00000000", "foregroundColor": "#FFFFFFFF", "edgeType": "DROP_SHADOW", "edgeColor": "#000000FF", "fontScale": 1.0, "fontGenericFamily": "SANS_SERIF" } })).map_err(gone)?;
                    }
                }
            }
            _ => {}
        }
    }
}

/// A late answer about a cancelled cast can't start the film.
fn wait_for_release(state: &Mutex<State>, orders: &Receiver<Order>) -> Result<bool, String> {
    state.lock().unwrap().ready = true;
    let until = Instant::now() + OPENS;
    let got = loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() { break Err("The player here didn’t let go of the film.".into()); }
        match orders.recv_timeout(left) {
            Ok(Order::Released) => break Ok(true),
            Ok(Order::Stop | Order::Leave) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break Ok(false),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break Err("The player here didn’t let go of the film.".into()),
            _ => {}
        }
    };
    state.lock().unwrap().ready = false;
    got
}

/// The film `key`, ready to be cut. A playlist that allows one stream may still count the one that has just ended here, so
/// a source that doesn't answer is asked again.
fn open(core: &Core, key: &str, choice: &Choice, from: i64, handoff: Option<u64>, active: Weak<()>) -> Result<(Film, Option<TvPlay>), String> {
    let maker = MAKER.get().cloned().unwrap_or_else(|| Arc::new(sound::Program));
    if active.strong_count() == 0 { return Err("The cast ended.".into()); }
    let (url, agent, slot) = core.api.for_tv(core, key, handoff).ok_or("That title can’t be opened right now.")?;
    let mut trouble = Trouble::Away;
    for wait in [0, 2, 4] {
        std::thread::sleep(Duration::from_secs(wait));
        if active.strong_count() == 0 { return Err("The cast ended.".into()); }
        let held = if handoff.is_some() { held(key) } else { None };
        let place = if let Some(film) = held { Place::Held(film) } else if url.starts_with("http") { Place::Web { url: url.clone(), agent: agent.clone() } } else { Place::File(url.clone().into()) };
        match Bytes::open(place).and_then(|b| Film::open(b, choice, maker.clone())).and_then(|f| f.warm(from).map(|_| f)) {
            Ok(film) => return Ok((film, slot)),
            Err(t) => trouble = t,
        }
        if trouble != Trouble::Away {
            break;
        }
    }
    Err(match trouble {
        Trouble::Away => "The source didn’t answer.".into(),
        Trouble::Format(why) => format!("This copy can’t go to a TV: {why}. Another one may."),
        Trouble::Sound => "This device can’t make its sound ready for a TV. Another copy may work.".into(),
    })
}

/// Keeps this device from going to sleep while it feeds a TV. Its screen may go dark. Windows is asked here, and an app on
/// Android asks for itself (`on_feeding`).
struct Awake { title: String, tv: String, playing: Option<bool> }

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetThreadExecutionState(how: u32) -> u32;
}

/// Keeps this computer from going to sleep while a stream passes through it (pass.rs): for the thread that asks.
pub(crate) fn stay_awake(on: bool) {
    // SAFETY: as in `Awake`.
    #[cfg(windows)]
    unsafe { SetThreadExecutionState(if on { 0x8000_0001 } else { 0x8000_0000 }) };
    let _ = on;
}

impl Awake {
    fn new(title: String, tv: &str) -> Awake {
        // SAFETY: it takes flags and no pointers, and holds for this thread: ES_CONTINUOUS and ES_SYSTEM_REQUIRED.
        #[cfg(windows)]
        unsafe { SetThreadExecutionState(0x8000_0001) };
        let mut awake = Awake { title, tv: tv.into(), playing: None };
        awake.shows(true);
        awake
    }

    fn shows(&mut self, playing: bool) {
        if self.playing.replace(playing) != Some(playing) {
            if let Some(tell) = TOLD.get() { tell(Some(Feeding { title: &self.title, tv: &self.tv, playing })); }
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: as above; ES_CONTINUOUS alone ends it.
        #[cfg(windows)]
        unsafe { SetThreadExecutionState(0x8000_0000) };
        if let Some(tell) = TOLD.get() { tell(None); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::gate::{Gate, Player};

    #[test]
    fn the_tv_waits_for_this_cast_and_keeps_its_place_through_a_late_position() {
        let gate: &'static Gate = Box::leak(Box::new(Gate::new(|| true, || false)));
        let key = "movie|p|a";
        let local = Player::Near(Some(std::net::Ipv4Addr::LOCALHOST.into()));
        assert!(gate.play("p", key, local.clone(), 1, false));
        let from = gate.local_for_tv("p", key, 1).unwrap();
        let state = Arc::new(Mutex::new(State { key: key.into(), generation: "new".into(), ..Default::default() }));
        let (orders, rx) = std::sync::mpsc::channel();
        let (opened, answer) = std::sync::mpsc::channel();
        let worker = state.clone();
        let thread = std::thread::spawn(move || {
            if wait_for_release(&worker, &rx).unwrap() {
                opened.send(gate.tv("p", key, 1, Some(from)).unwrap()).unwrap();
            }
        });
        let tv = Receivers::default();
        *tv.now.lock().unwrap() = Some(Session { id: "cast:test".into(), orders, state: state.clone(), thread });
        let until = Instant::now() + Duration::from_secs(3);
        while !state.lock().unwrap().ready {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        let wrong = tv.command("cast:test", &json!({ "type": "release", "key": "movie|p|b", "generation": "new" })).unwrap();
        assert_eq!(wrong.1["sent"], false, "a release for another film doesn't stop this TV's session");
        let release = |generation: &str| tv.command("cast:test", &json!({ "type": "released", "generation": generation, "key": key })).unwrap().1["sent"] == true;
        assert!(!release("old"));
        assert!(answer.try_recv().is_err());
        assert!(gate.playing_at("p", &local));
        assert!(release("new"));
        assert!(!release("new"));
        let slot = answer.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!gate.playing_at("p", &local));
        gate.heard("p", key, true);
        assert!(gate.play_checked("p", "next", local.clone(), 1, false).is_none());
        drop(slot);
        assert!(gate.play_checked("p", "next", local, 1, false).is_some());
        tv.now.lock().unwrap().take().unwrap().thread.join().unwrap();
    }

    #[test]
    fn a_stop_before_the_release_leaves_the_source_unopened() {
        let (orders, rx) = std::sync::mpsc::channel();
        orders.send(Order::Stop).unwrap();
        orders.send(Order::Released).unwrap();
        assert!(!wait_for_release(&Mutex::new(State::default()), &rx).unwrap());
        let (orders, rx) = std::sync::mpsc::channel();
        orders.send(Order::Released).unwrap();
        assert!(wait_for_release(&Mutex::new(State::default()), &rx).unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let active = Arc::new(());
        let weak = Arc::downgrade(&active);
        drop(active);
        let dir = std::env::temp_dir().join(format!("jasktv-tv-cancel-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let core = crate::api::position_tests::test_core(&dir);
        let err = match open(&core, "movie|p|a", &Choice::default(), 0, None, weak) {
            Err(e) => e,
            Ok(_) => panic!("a cancelled cast opened a source"),
        };
        assert_eq!(err, "The cast ended.", "a cancelled cast opens no source");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
