//! One sending: a maker thread that cuts parts ahead of the room's position and a sender thread that holds the one
//! WebSocket to the relay. Between them is a queue of three parts per rendition, so a full socket slows the maker down
//! and memory stays where it is.
use super::encode::{Maker, Preset};
use super::seal::{self, Head};
use super::{Feed, Material, Rung};
use crate::rooms::share::Stop;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tungstenite::Message;

/// How far ahead of the room's position parts are made.
pub(crate) const AHEAD_MS: i64 = 10_000;
/// Parts waiting for the socket, per rendition.
pub(crate) const QUEUE: usize = 3;
/// A position further from where it should be than this is a seek.
const SEEK_MS: i64 = 2500;
const STATE_EVERY: Duration = Duration::from_secs(2);

/// Whether a part that begins at `start_ms` is due to be made with the room at `at_ms`.
pub(crate) fn due(start_ms: i64, at_ms: i64) -> bool {
    start_ms <= at_ms.saturating_add(AHEAD_MS)
}

/// Notices when what was made is useless: another item, another playback generation, or a position that isn't where
/// the last one and the time passed since say it should be.
#[derive(Default)]
pub(crate) struct Tracker {
    last: Option<(i64, i64, bool)>,
    item: String,
    gen: u64,
}

impl Tracker {
    /// True when a new epoch begins (also the first time).
    pub fn observe(&mut self, now_ms: i64, at_ms: i64, playing: bool, item: &str, gen: u64) -> bool {
        let moved = match self.last {
            None => true,
            Some((then, was_at, was_playing)) => {
                let predicted = if was_playing { was_at + (now_ms - then).max(0) } else { was_at };
                item != self.item || gen != self.gen || (at_ms - predicted).abs() > SEEK_MS
            }
        };
        self.last = Some((now_ms, at_ms, playing));
        self.item = item.to_string();
        self.gen = gen;
        moved
    }
}

pub(crate) struct Msg {
    pub rendition: u8,
    pub kind: u8,
    pub epoch: u32,
    pub seq: u64,
    pub key: bool,
    pub media_ms: u64,
    pub len_ms: u32,
    pub body: Arc<Vec<u8>>,
}

#[derive(Default)]
struct Inner {
    first: VecDeque<Msg>,
    rings: [VecDeque<Msg>; 3],
    epoch: u32,
}

#[derive(Default)]
pub(crate) struct Queue {
    inner: Mutex<Inner>,
    cv: Condvar,
}

impl Queue {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An opening goes before any part, and there are only as many as renditions.
    pub fn push_first(&self, m: Msg) {
        let mut g = self.lock();
        if m.epoch == g.epoch {
            g.first.push_back(m);
            self.cv.notify_all();
        }
    }

    /// Waits while this rendition has its three parts waiting. False: not queued, because the epoch moved on or it stopped.
    pub fn push(&self, m: Msg, stop: &Stop) -> bool {
        let mut g = self.lock();
        loop {
            if stop.stopped() || m.epoch != g.epoch {
                return false;
            }
            if g.rings[usize::from(m.rendition)].len() < QUEUE {
                g.rings[usize::from(m.rendition)].push_back(m);
                self.cv.notify_all();
                return true;
            }
            g = self.cv.wait_timeout(g, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// The next to send: openings first, then the part that is earliest in the film.
    pub fn pop(&self, wait: Duration) -> Option<Msg> {
        let mut g = self.lock();
        if g.first.is_empty() && g.rings.iter().all(|r| r.is_empty()) {
            g = self.cv.wait_timeout(g, wait).unwrap_or_else(|e| e.into_inner()).0;
        }
        let m = match g.first.pop_front() {
            Some(m) => Some(m),
            None => {
                let r = (0..3).filter(|&r| !g.rings[r].is_empty()).min_by_key(|&r| g.rings[r].front().map_or(u64::MAX, |m| m.media_ms));
                r.and_then(|r| g.rings[r].pop_front())
            }
        };
        self.cv.notify_all();
        m
    }

    /// A new epoch: everything waiting is of the old one.
    pub fn reset(&self, epoch: u32) {
        let mut g = self.lock();
        g.first.clear();
        g.rings.iter_mut().for_each(|r| r.clear());
        g.epoch = epoch;
        self.cv.notify_all();
    }

    pub fn waiting(&self, rendition: usize) -> usize {
        self.lock().rings[rendition].len()
    }
}

#[derive(Default, Clone)]
pub(crate) struct Status {
    pub connected: bool,
    pub viewers: u32,
    pub by: Vec<u32>,
    pub out_bps: u64,
    pub problem: Option<String>,
}

pub(crate) struct Shared {
    pub stop: Stop,
    pub queue: Queue,
    epoch: AtomicU32,
    wanted: Mutex<Vec<u8>>,
    pub status: Mutex<Status>,
    pub sent_bytes: AtomicU64,
}

impl Shared {
    pub fn new() -> Arc<Shared> {
        let s = Shared { stop: Stop::new(), queue: Queue::default(), epoch: AtomicU32::new(0), wanted: Mutex::default(), status: Mutex::default(), sent_bytes: AtomicU64::new(0) };
        Arc::new(s)
    }
    pub fn epoch(&self) -> u32 {
        self.epoch.load(Ordering::SeqCst)
    }
    /// What was made is useless: a seek, another item, or a new connection. The epoch only ever rises.
    pub fn new_epoch(&self) -> u32 {
        let e = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.queue.reset(e);
        e
    }
    pub fn wanted(&self) -> Vec<u8> {
        self.wanted.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn set_wanted(&self, w: Vec<u8>) {
        *self.wanted.lock().unwrap_or_else(|e| e.into_inner()) = w;
    }
    pub fn problem(&self, why: &str) {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).problem = Some(why.to_string());
    }
    pub fn snapshot(&self) -> Status {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn sleep_unless_stopped(shared: &Shared, ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until && !shared.stop.stopped() {
        std::thread::sleep(Duration::from_millis(20).min(until - Instant::now()));
    }
}

/// The maker: follows the room and keeps the queue full for the renditions that are wanted, and only those.
pub(crate) fn make(shared: Arc<Shared>, feed: Arc<dyn Feed>, mut maker: Box<dyn Maker>, rungs: Vec<Rung>, clock: Arc<dyn Fn() -> i64 + Send + Sync>, first: Arc<dyn Material>, first_item: String) {
    let mut tracker = Tracker::default();
    let mut item = first_item;
    let mut material: Option<Arc<dyn Material>> = Some(first);
    let (mut mine, mut next) = (u32::MAX, 0usize);
    let mut sent_init = [false; 3];
    let mut low_init: [Option<Vec<u8>>; 3] = [None, None, None];
    while !shared.stop.stopped() {
        let Some(st) = feed.state() else { break };
        if st.ended {
            break;
        }
        if material.is_none() || st.item != item {
            match feed.open() {
                Ok(m) => {
                    if let Err(why) = check(&*maker, &*m, &rungs) {
                        shared.problem(&why);
                        break;
                    }
                    material = Some(m);
                    item = st.item.clone();
                }
                Err(why) => {
                    shared.problem(&why);
                    break;
                }
            }
        }
        let Some(mat) = material.clone() else { break };
        if tracker.observe(clock(), st.at_ms, st.playing, &st.item, st.gen) {
            shared.new_epoch();
        }
        if shared.epoch() != mine {
            mine = shared.epoch();
            sent_init = [false; 3];
            low_init = [None, None, None];
            next = mat.index_at(st.at_ms);
        }
        let wanted: Vec<u8> = shared.wanted().into_iter().filter(|w| usize::from(*w) < rungs.len()).collect();
        if wanted.is_empty() {
            // Nobody watches: stay where the room is, and make nothing.
            next = mat.index_at(st.at_ms);
            sleep_unless_stopped(&shared, 100);
            continue;
        }
        if next >= mat.count() || !due(mat.span_ms(next).0, st.at_ms) {
            sleep_unless_stopped(&shared, 100);
            continue;
        }
        let (start, len) = mat.span_ms(next);
        let part = match mat.part(next) {
            Ok(p) => p,
            Err(why) => {
                shared.problem(&why);
                break;
            }
        };
        let lows: Vec<(u8, Preset)> = wanted.iter().filter_map(|w| match rungs[usize::from(*w)] { Rung::Low(p) => Some((*w, p)), Rung::Orig => None }).collect();
        let msg = |r: u8, kind: u8, seq: u64, key: bool, body: Arc<Vec<u8>>| Msg { rendition: r, kind, epoch: mine, seq, key, media_ms: start.max(0) as u64, len_ms: len.max(0) as u32, body };
        if !lows.is_empty() {
            let presets: Vec<Preset> = lows.iter().map(|l| l.1).collect();
            match maker.make(&presets, &*mat, std::slice::from_ref(&part)) {
                Ok(made) => {
                    for (w, p) in &lows {
                        let Some(m) = made.iter().find(|m| m.preset == *p) else { continue };
                        let r = usize::from(*w);
                        if low_init[r].is_none() {
                            low_init[r] = Some(m.init.clone());
                        }
                        if !sent_init[r] {
                            sent_init[r] = true;
                            shared.queue.push_first(msg(*w, seal::INIT, 0, false, Arc::new(m.init.clone())));
                        }
                        if let Some(body) = m.parts.first() {
                            shared.queue.push(msg(*w, seal::PART, next as u64, true, Arc::new(body.clone())), &shared.stop);
                        }
                    }
                }
                Err(why) => {
                    shared.problem(&why);
                    break;
                }
            }
        }
        for w in &wanted {
            if rungs[usize::from(*w)] != Rung::Orig {
                continue;
            }
            let r = usize::from(*w);
            if !sent_init[r] {
                sent_init[r] = true;
                shared.queue.push_first(msg(*w, seal::INIT, 0, false, Arc::new(mat.opening())));
            }
            shared.queue.push(msg(*w, seal::PART, next as u64, true, part.clone()), &shared.stop);
        }
        if shared.epoch() == mine {
            next += 1;
        }
    }
    shared.stop.cancel();
}

/// Refusals that can be known once the film is open.
fn check(maker: &dyn Maker, m: &dyn Material, rungs: &[Rung]) -> Result<(), String> {
    if m.count() == 0 {
        return Err("There is nothing in this film to send.".into());
    }
    if rungs.iter().any(|r| matches!(r, Rung::Low(_))) {
        maker.ready(m.hdr())?;
    }
    Ok(())
}

pub(crate) struct Link {
    pub url: String,
    pub host_key: String,
    pub key: [u8; 32],
    pub room: String,
    pub renditions: Vec<Value>,
    pub max_viewers: u32,
}

/// The sender: one connection, kept; when it drops it is made again, with a new epoch each time.
pub(crate) fn send(shared: Arc<Shared>, feed: Arc<dyn Feed>, link: Link) {
    let mut wait = 1u64;
    while !shared.stop.stopped() {
        let began = Instant::now();
        let result = once(&shared, &*feed, &link);
        shared.status.lock().unwrap_or_else(|e| e.into_inner()).connected = false;
        shared.new_epoch();
        match result {
            Ok(()) => break,
            Err(Ended::Refused(why)) => {
                shared.problem(&why);
                break;
            }
            Err(Ended::Dropped(why)) => {
                shared.problem(&why);
                if began.elapsed() > Duration::from_secs(20) {
                    wait = 1;
                }
                sleep_unless_stopped(&shared, wait * 1000);
                wait = (wait * 2).min(30);
            }
        }
    }
    shared.stop.cancel();
}

enum Ended {
    Refused(String),
    Dropped(String),
}

type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

fn dropped(e: impl std::fmt::Display) -> Ended {
    Ended::Dropped(format!("The line to the relay dropped ({e}); trying again."))
}

fn connect(link: &Link) -> Result<Ws, Ended> {
    use std::net::ToSocketAddrs;
    use tungstenite::client::IntoClientRequest;
    let mut request = format!("{}/v1/host", link.url.trim_end_matches('/')).into_client_request().map_err(|_| Ended::Refused("The relay's address isn't one.".into()))?;
    let bearer = format!("Bearer {}", link.host_key).parse().map_err(|_| Ended::Refused("The relay key has characters it can't have.".into()))?;
    request.headers_mut().insert("authorization", bearer);
    let host = request.uri().host().unwrap_or("").trim_matches(['[', ']']).to_string();
    let port = request.uri().port_u16().unwrap_or(if request.uri().scheme_str() == Some("ws") { 80 } else { 443 });
    let mut last = dropped("no address");
    for at in (host.as_str(), port).to_socket_addrs().map_err(dropped)? {
        let stream = match std::net::TcpStream::connect_timeout(&at, Duration::from_secs(10)) {
            Ok(s) => s,
            Err(e) => {
                last = dropped(e);
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
        return match tungstenite::client_tls(request, stream) {
            Ok((ws, _)) => Ok(ws),
            Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))) if r.status().as_u16() == 401 => Err(Ended::Refused("The relay doesn't accept this key.".into())),
            Err(tungstenite::HandshakeError::Failure(e)) => Err(dropped(e)),
            Err(tungstenite::HandshakeError::Interrupted(_)) => Err(dropped("timed out")),
        };
    }
    Err(last)
}

/// A short wait for what the relay says, so that sending goes on between.
fn short_wait(ws: &mut Ws) {
    use tungstenite::stream::MaybeTlsStream;
    let t = Some(Duration::from_millis(5));
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => { let _ = s.set_read_timeout(t); }
        MaybeTlsStream::Rustls(s) => { let _ = s.sock.set_read_timeout(t); }
        _ => {}
    }
}

fn once(shared: &Shared, feed: &dyn Feed, link: &Link) -> Result<(), Ended> {
    let mut ws = connect(link)?;
    ws.send(Message::text(json!({ "t": "open", "room": link.room, "renditions": link.renditions, "max_viewers": link.max_viewers, "live": false }).to_string())).map_err(dropped)?;
    short_wait(&mut ws);
    // This connection's parts are of an epoch of its own, so that the relay starts them clean.
    shared.new_epoch();
    shared.status.lock().unwrap_or_else(|e| e.into_inner()).connected = true;
    let (mut state_seq, mut state_at, mut state_key) = (0u64, Instant::now().checked_sub(STATE_EVERY).unwrap_or_else(Instant::now), (String::new(), false, u32::MAX));
    let mut ping = Instant::now();
    loop {
        if shared.stop.stopped() {
            let _ = ws.send(Message::text(json!({ "t": "close" }).to_string()));
            let _ = ws.close(None);
            return Ok(());
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                match v["t"].as_str() {
                    Some("wanted") => shared.set_wanted(v["renditions"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as u8)).collect()).unwrap_or_default()),
                    Some("viewers") => {
                        let mut s = shared.status.lock().unwrap_or_else(|e| e.into_inner());
                        s.viewers = v["n"].as_u64().unwrap_or(0) as u32;
                        s.by = v["by"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect()).unwrap_or_default();
                        s.out_bps = v["out_bps"].as_u64().unwrap_or(0);
                    }
                    Some("refused") => {
                        let why = match v["why"].as_str() {
                            Some("rooms") => "The relay's plan has no room for another room.",
                            Some("taken") => "Somebody else's room has this id on the relay.",
                            Some("rate") => "This is sending more than the relay's plan allows.",
                            _ => "The relay refused this room.",
                        };
                        return Err(Ended::Refused(why.into()));
                    }
                    _ => {}
                }
            }
            Ok(Message::Close(_)) => return Err(dropped("closed")),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(dropped(e)),
        }
        let epoch = shared.epoch();
        if let Some(st) = feed.state() {
            let key = (st.item.clone(), st.playing, epoch);
            if state_key != key || state_at.elapsed() >= STATE_EVERY {
                let plain = json!({ "title": st.title, "playing": st.playing, "at_ms": st.at_ms, "sent_at_ms": crate::link::now_ms(), "duration_ms": st.duration_ms, "item": st.item });
                let head = Head { kind: seal::STATE, rendition: 0, key: false, epoch, seq: state_seq, media_ms: st.at_ms.max(0) as u64, len_ms: 0 };
                state_seq += 1;
                ws.send(Message::Binary(seal::seal(&link.key, &head, plain.to_string().as_bytes()))).map_err(dropped)?;
                (state_at, state_key) = (Instant::now(), key);
            }
        }
        if ping.elapsed() > Duration::from_secs(20) {
            ws.send(Message::Ping(Vec::new())).map_err(dropped)?;
            ping = Instant::now();
        }
        let Some(m) = shared.queue.pop(Duration::from_millis(40)) else { continue };
        if m.epoch != shared.epoch() {
            continue;
        }
        let head = Head { kind: m.kind, rendition: m.rendition, key: m.key, epoch: m.epoch, seq: m.seq, media_ms: m.media_ms, len_ms: m.len_ms };
        let sealed = seal::seal(&link.key, &head, &m.body);
        let n = sealed.len() as u64;
        ws.send(Message::Binary(sealed)).map_err(dropped)?;
        shared.sent_bytes.fetch_add(n, Ordering::Relaxed);
    }
}
