//! Sending the room's film to many browsers through a relay (the host's side; the relay is `rust/relay`). The film is
//! cut into parts that begin with key frames, lower renditions are made with ffmpeg only for what the relay says is
//! watched, and every part is sealed with a key that is only ever in the link after `#`, so the relay sees sizes and
//! timing and nothing else. Only a room's host uses this, and only while sending is on.
mod budget;
mod encode;
mod seal;
mod session;

use crate::Core;
use budget::{advise, preselect, Choice, LOWER};
use encode::{Ffmpeg, Maker, Preset};
use serde_json::{json, Value};
use session::{Link, Shared};
use std::sync::{Arc, Mutex};

/// What is cut from the film: the parts and what describes them. `tv::Cut` is the real one.
pub(crate) trait Material: Send + Sync {
    fn opening(&self) -> Vec<u8>;
    fn count(&self) -> usize;
    /// When part `i` begins and how long it is, in ms.
    fn span_ms(&self, i: usize) -> (i64, i64);
    fn part(&self, i: usize) -> Result<Arc<Vec<u8>>, String>;
    fn codec(&self) -> String;
    fn shape(&self) -> (u32, u32);
    fn bps(&self) -> u64;
    fn duration_ms(&self) -> i64;
    /// Whether the picture is HDR. Nothing in the cut says so yet, so a film is taken for SDR.
    fn hdr(&self) -> bool {
        false
    }
    fn index_at(&self, ms: i64) -> usize {
        (0..self.count()).rev().find(|i| self.span_ms(*i).0 <= ms).unwrap_or(0)
    }
}

/// What the room is doing, as far as the sender follows it.
#[derive(Clone, Debug, Default)]
pub(crate) struct FeedState {
    pub item: String,
    pub gen: u64,
    pub title: String,
    pub playing: bool,
    pub at_ms: i64,
    pub duration_ms: i64,
    pub ended: bool,
}

pub(crate) trait Feed: Send + Sync {
    /// None: there is no room any more.
    fn state(&self) -> Option<FeedState>;
    /// The film the room plays now, cut; or in plain words why it can't be.
    fn open(&self) -> Result<Arc<dyn Material>, String>;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Rung {
    Orig,
    Low(Preset),
}

impl Rung {
    fn from_id(id: &str) -> Option<Rung> {
        if id == "orig" { Some(Rung::Orig) } else { Preset::from_id(id).map(Rung::Low) }
    }
}

/// A running sending.
struct Active {
    shared: Arc<Shared>,
    kill: Box<dyn Fn() + Send + Sync>,
    link: String,
    chosen: Vec<&'static str>,
    max_viewers: u32,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.shared.stop.cancel();
        (self.kill)();
    }
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

fn active() -> std::sync::MutexGuard<'static, Option<Active>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sending ends: turned off, the host left, or the room ended. Its programs end with it.
pub(crate) fn close() {
    active().take();
}

const WATCH: &str = "https://zedtv.jask-aran.com/watch/";

/// The host part of the relay's address, which is all a viewer's page needs to find it.
fn relay_host(url: &str) -> Option<String> {
    let rest = url.trim().split_once("://").map_or(url.trim(), |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    (!host.is_empty() && !host.contains(['@', ' '])).then(|| host.to_string())
}

/// The websocket address of the relay for a configured address (which may be written as https://, wss:// or bare).
fn socket_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    match u.split_once("://") {
        Some(("https" | "wss", r)) => format!("wss://{r}"),
        Some(("http" | "ws", r)) => format!("ws://{r}"),
        _ => format!("wss://{u}"),
    }
}

/// The link anyone can open. The key is only in what follows `#`, which a browser never sends anywhere.
fn build_link(url: &str, room: &str, key: &[u8; 32]) -> Option<String> {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key);
    Some(format!("{WATCH}#{}/{room}/{b64}", relay_host(url)?))
}

fn settings(core: &Core) -> Option<(String, String)> {
    let get = |k: &str| core.link.synced(|s| s.settings.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string())).filter(|v| !v.is_empty());
    Some((get("relayUrl")?, get("relayKey")?))
}

/// Why sending can't be turned on, in plain words; None when it can.
fn why_not(have_settings: bool, room: Option<&FeedState>, live: bool) -> Option<&'static str> {
    if !have_settings {
        Some("Set the relay's address and key in Settings first.")
    } else if room.is_none() {
        Some("Only the host of a room can send its stream.")
    } else if live {
        Some("Live channels can't be sent through the relay yet.")
    } else {
        None
    }
}

/// Starts sending. The film is opened here, so that a refusal comes back at once in words.
fn begin(feed: Arc<dyn Feed>, maker: Box<dyn Maker>, ids: &[&str], url: &str, host_key: &str, max_viewers: u32, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Result<Active, String> {
    if ids.is_empty() || ids.len() > 3 {
        return Err("Choose one to three renditions.".into());
    }
    let mut rungs = Vec::new();
    for id in ids {
        let r = Rung::from_id(id).ok_or("That rendition doesn't exist.")?;
        if rungs.contains(&r) {
            return Err("Each rendition can only be chosen once.".into());
        }
        rungs.push(r);
    }
    // Best first: the Original, then the sizes from the largest down. The relay's rendition 0 is the best.
    let place = |r: &Rung| match r { Rung::Orig => 0, Rung::Low(p) => 10_000 - p.height() };
    rungs.sort_by_key(place);
    let st = feed.state().ok_or("Only the host of a room can send its stream.")?;
    let mat = feed.open()?;
    if mat.count() == 0 {
        return Err("There is nothing in this film to send.".into());
    }
    if rungs.iter().any(|r| matches!(r, Rung::Low(_))) {
        maker.ready(mat.hdr())?;
    }
    let (sw, sh) = mat.shape();
    let renditions: Vec<Value> = rungs
        .iter()
        .map(|r| match r {
            Rung::Orig => json!({ "bps": mat.bps().max(1), "w": sw, "h": sh, "codec": mat.codec() }),
            Rung::Low(p) => {
                let w = if sh == 0 { p.height() * 16 / 9 } else { (p.height() * sw / sh) & !1 };
                json!({ "bps": p.bps(), "w": w, "h": p.height(), "codec": p.codec() })
            }
        })
        .collect();
    let key_hex = jasktv_engine::random_hex(32);
    let key = seal::from_hex(&key_hex).ok_or("No random key could be made.")?;
    let room = jasktv_engine::random_hex(16);
    let link = build_link(url, &room, &key).ok_or("The relay's address isn't one.")?;
    let shared = Shared::new();
    let kill = maker.killer();
    {
        let (shared, feed, rungs) = (shared.clone(), feed.clone(), rungs.clone());
        std::thread::spawn(move || session::make(shared, feed, maker, rungs, clock, mat, st.item));
    }
    let l = Link { url: socket_url(url), host_key: host_key.to_string(), key, room, renditions, max_viewers };
    {
        let shared = shared.clone();
        std::thread::spawn(move || session::send(shared, feed, l));
    }
    let chosen = rungs.iter().map(|r| match r { Rung::Orig => "orig", Rung::Low(p) => LOWER.iter().find(|l| Preset::from_id(l.0) == Some(*p)).map_or("", |l| l.0) }).collect();
    Ok(Active { shared, kill, link, chosen, max_viewers })
}

struct NodeFeed;

impl Feed for NodeFeed {
    fn state(&self) -> Option<FeedState> {
        let (m, playing, at_ms, gen, ended) = super::net::relay_view()?;
        Some(FeedState { item: m.identity(), gen, title: m.title.clone(), playing, at_ms, duration_ms: m.runtime_ms, ended })
    }

    fn open(&self) -> Result<Arc<dyn Material>, String> {
        let (m, ..) = super::net::relay_view().ok_or("Only the host of a room can send its stream.")?;
        let key = m.ids.iter().find(|(k, _)| k == "key").map(|(_, v)| v.clone()).unwrap_or_default();
        if key.starts_with("live|") {
            return Err("Live channels can't be sent through the relay yet.".into());
        }
        if key.starts_with("own:") {
            return match super::net::host_source(&m) {
                Ok(super::share::Source::File(p)) => crate::tv::cut_for_relay(Some(p), &key),
                _ => Err("That file isn't on this device to send.".into()),
            };
        }
        crate::tv::cut_for_relay(None, &key)
    }
}

fn original_bps(core: &Core) -> u64 {
    let Some((m, ..)) = super::net::relay_view() else { return 0 };
    let _ = core;
    match (super::net::host_source(&m), m.runtime_ms) {
        (Ok(super::share::Source::File(p)), ms) if ms > 0 => std::fs::metadata(p).map_or(0, |f| f.len().saturating_mul(8000) / ms as u64),
        _ => 0,
    }
}

fn status(core: &Core) -> Value {
    let st = NodeFeed.state();
    let live = super::net::relay_view().is_some_and(|(m, ..)| m.ids.iter().any(|(k, v)| k == "key" && v.starts_with("live|")));
    let configured = settings(core).is_some();
    let why = why_not(configured, st.as_ref(), live);
    let g = active();
    let measured = g.as_ref().map_or(0, |_| 0u64);
    let mut choices: Vec<Choice> = advise(measured, original_bps(core));
    if crate::skips::tools().is_none() {
        choices.retain(|c| c.id == "orig");
    }
    let unknown = measured == 0;
    let list: Vec<Value> = choices.iter().map(|c| json!({ "id": c.id, "name": c.name, "bps": c.bps, "fits": c.fits || unknown })).collect();
    let mut v = json!({ "available": why.is_none(), "on": g.is_some(), "choices": list, "preselect": preselect(&choices, measured), "measured": !unknown });
    if let Some(w) = why {
        v["why"] = json!(w);
    }
    if let Some(a) = g.as_ref() {
        let s = a.shared.snapshot();
        v["chosen"] = json!(a.chosen);
        v["maxViewers"] = json!(a.max_viewers);
        v["viewers"] = json!(s.viewers);
        v["by"] = json!(s.by);
        v["out_bps"] = json!(s.out_bps);
        v["link"] = json!(a.link);
        if let Some(p) = s.problem {
            v["problem"] = json!(p);
        }
    }
    v
}

/// `/api/room/relay`: no body reads how things are; a body turns sending on ({on:true, choices, max_viewers}) or off.
pub(crate) fn route(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let Some(body) = body else { return (200, status(core)) };
    let Ok(v) = serde_json::from_slice::<Value>(body) else { return (400, json!({ "error": "Expected {on}." })) };
    match v["on"].as_bool() {
        Some(false) => close(),
        Some(true) => {
            let Some((url, key)) = settings(core) else { return (409, json!({ "error": "Set the relay's address and key in Settings first." })) };
            let ids: Vec<String> = v["choices"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            let max = v["max_viewers"].as_u64().unwrap_or(25).clamp(1, 1000) as u32;
            let Some(maker) = Ffmpeg::new().map(|f| Box::new(f) as Box<dyn Maker>).or_else(|| ids.iter().all(|i| *i == "orig").then(|| Box::new(NoMaker) as Box<dyn Maker>)) else {
                return (409, json!({ "error": "ffmpeg isn't on this device, so only the Original can be sent." }));
            };
            close();
            match begin(Arc::new(NodeFeed), maker, &ids, &url, &key, max, Arc::new(crate::link::now_ms)) {
                Ok(a) => *active() = Some(a),
                Err(e) => return (409, json!({ "error": e })),
            }
        }
        None => return (400, json!({ "error": "Expected {on}." })),
    }
    (200, status(core))
}

/// For when only the Original is sent and there is no ffmpeg.
struct NoMaker;

impl Maker for NoMaker {
    fn make(&mut self, _: &[Preset], _: &dyn Material, _: &[Arc<Vec<u8>>]) -> Result<Vec<encode::Made>, String> {
        Err("ffmpeg isn't on this device.".into())
    }
    fn killer(&self) -> Box<dyn Fn() + Send + Sync> {
        Box::new(|| {})
    }
    fn ready(&self, _: bool) -> Result<(), String> {
        Err("ffmpeg isn't on this device.".into())
    }
}

#[cfg(test)]
mod tests;
