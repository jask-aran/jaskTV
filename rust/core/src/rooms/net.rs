//! Watch together between devices: the host's app orders everything and every member is connected to the host only.
//! The account server hands over a code room's knock and answer (POST /v1/rooms, /v1/rooms/join, /v1/rooms/answer,
//! DELETE /v1/rooms); the hello and reply carry an iroh address and a one-time secret, and a connection without them
//! is closed. Until away.rs carries both ALPNs on its one endpoint, a room uses an endpoint of its own; chat and
//! reactions stay in RAM. Nothing starts until a room opens, and everything stops when it ends or is left.

use super::state::{Down, Follower, Has, Media, Member, No, Room, To, Up, View};
use crate::Core;
use iroh::endpoint::{presets, Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, RelayMode};
use serde::{Deserialize, Serialize};
use std::io::Read;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(crate) const ALPN: &[u8] = b"jasktv/room/1";
/// A control frame; a room of eight with every member listed fits well inside this.
const MOST: usize = 64 * 1024;
/// The account server refuses a hello or reply longer than this.
const HELLO_MOST: usize = 4096;
/// Chat kept in memory for the open room, and nothing after it ends.
const CHAT_KEEP: usize = 100;
/// How long a connection has to answer its first frame or a room request.
const WITHIN: Duration = Duration::from_secs(8);
/// How long the other side has in all to receive a last frame before the connection closes.
const LAST_WAIT: Duration = Duration::from_secs(2);
/// A guest's clock is kept fresh by a ping this often, which also keeps the connection alive.
const PING_EVERY: Duration = if cfg!(test) { Duration::from_millis(250) } else { Duration::from_secs(2) };
/// How long the host may stay silent before a guest cancels the connection and rejoins.
const HEARTBEAT: Duration = if cfg!(test) { Duration::from_secs(4) } else { Duration::from_secs(7) };
/// The most unanswered pings kept at once; a full set already means the host is silent.
const PING_KEEP: usize = 8;
/// How long a connection waits for its first Hello after the account server's answer.
const HELLO_WAIT: Duration = if cfg!(test) { Duration::from_millis(1000) } else { Duration::from_secs(8) };
/// The most bytes waiting for one connection, and how long one write may block before the peer is dropped.
const OUT_MOST: usize = 256 * 1024;
const OUT_WAIT: Duration = Duration::from_secs(8);
/// How many times a guest's local media answer asks the host again from the byte it already had after a break.
const MEDIA_RETRIES: usize = 3;
/// The most incoming control frames a connection may send in one window.
const IN_BURST: usize = if cfg!(test) { 400 } else { 40 };
const IN_WINDOW: Duration = Duration::from_secs(5);
/// How long a guest waits for the host's first answer before closing the endpoint.
const WAIT_HOST: Duration = if cfg!(test) { Duration::from_millis(500) } else { Duration::from_secs(600) };
/// How long a joined guest may resume its old seat without another knock.
const RESUME_FOR: Duration = if cfg!(test) { Duration::from_millis(6000) } else { Duration::from_secs(50) };
/// The account server keeps a room for twelve hours; the app enforces the same limit locally.
const ROOM_LIFE_MS: i64 = 12 * 60 * 60 * 1000;
/// How long a long poll for changes waits before answering with the same snapshot.
const WAIT: Duration = Duration::from_secs(20);
/// An unanswered knock or answered-but-unconnected admission is forgotten after this.
const KEEP_PENDING: Duration = Duration::from_secs(120);
/// At most this many knocks or admissions wait at once.
const MOST_PENDING: usize = 64;
/// When the host ticks seats after a member went: state keeps a gone member for a minute.
const AWAY_AFTER: Duration = if cfg!(test) { Duration::from_millis(120) } else { Duration::from_secs(61) };
/// After the first tick, how often seats are checked again while somebody is still away.
const RETICK: Duration = if cfg!(test) { Duration::from_millis(120) } else { Duration::from_secs(5) };
/// How long a dropped guest tries to come back, a little short of the minute its seat is kept.
const REJOIN_FOR: Duration = if cfg!(test) { Duration::from_millis(5000) } else { Duration::from_secs(55) };
/// How long one rejoin knock waits for the host's answer before knocking again.
const REJOIN_WAIT: Duration = if cfg!(test) { Duration::from_millis(200) } else { Duration::from_secs(8) };
/// How long between join attempts that failed to reach the account server.
const REJOIN_RETRY: Duration = if cfg!(test) { Duration::from_millis(60) } else { Duration::from_secs(2) };

fn clock() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as i64
}

/// Whether any outstanding ping has waited [limit] of running time, not counting our own late wakes since it was sent.
fn ping_overdue(pings: &HashMap<u64, i64>, sent_credit: &HashMap<u64, i64>, credit: i64, now: i64, limit: i64) -> bool {
    pings.iter().any(|(id, sent)| {
        let base = sent_credit.get(id).copied().unwrap_or(credit);
        now.saturating_sub(*sent).saturating_sub(credit.saturating_sub(base)) >= limit
    })
}

fn clean(s: &str, most: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(most).collect::<String>().trim().to_string()
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_secret(s: &str) -> bool { (16..=128).contains(&s.len()) }

fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |r, (x, y)| r | (x ^ y)) == 0
}

/// A guest's seat in this room, the same every time that account user knocks again, and never the host's id.
fn assigned_seat(room: &str, code: &str, user: &str) -> String {
    let d = Sha256::digest(format!("room-seat|{room}|{code}|{user}").as_bytes());
    format!("g-{}", d[..8].iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// What a guest sends through the account server in `join` (4 KB at most).
#[derive(Clone, Serialize, Deserialize)]
struct Hello {
    addr: EndpointAddr,
    secret: String,
    id: String,
    device: String,
    #[serde(default)]
    resume: Option<String>,
}

/// What the host sends back through the account server in `answer` (4 KB at most).
#[derive(Clone, Serialize, Deserialize)]
struct Reply {
    addr: EndpointAddr,
    secret: String,
}

/// The first frame on the iroh stream: both one-time secrets and the guest's chosen id (checked, never used as a seat).
#[derive(Serialize, Deserialize)]
struct Auth {
    guest: String,
    reply: String,
    id: String,
    #[serde(default)]
    resume: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Ack {
    ok: bool,
    #[serde(default)]
    seat: String,
    #[serde(default)]
    resume: String,
}

/// What a guest asks the host for: the sharing ticket, the item and playback generation it was granted for, and
/// optionally a byte range. Nothing else is accepted.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
struct MediaAsk {
    ticket: String,
    item: String,
    generation: u64,
    #[serde(default)]
    range: Option<MediaRange>,
}

impl MediaAsk {
    /// A player may ask for the old address long after a switch. Bind it to this grant without putting the ticket in the URL.
    fn query(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(self.generation.to_be_bytes());
        hash.update((self.ticket.len() as u64).to_be_bytes());
        hash.update(self.ticket.as_bytes());
        hash.update(self.item.as_bytes());
        format!("stream={:x}", hash.finalize())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct MediaRange {
    from: u64,
    #[serde(default)]
    to: Option<u64>,
}

/// The host's small answer before the bytes: status, whole length when known, the range it serves, and content type.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
struct MediaHead {
    status: u16,
    #[serde(default)]
    length: Option<u64>,
    #[serde(default)]
    from: u64,
    #[serde(default)]
    to: u64,
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    error: Option<String>,
}

impl MediaHead {
    fn refused(status: u16, why: &str) -> Self {
        MediaHead { status, error: Some(why.to_string()), ..MediaHead::default() }
    }

    /// Whether this answers `range` for the asked whole length; a retry must not take another file's bytes for it.
    fn answers(&self, range: Option<MediaRange>) -> bool {
        match (self.status, self.length, range) {
            (200, None, None) => self.from == 0 && self.to == 0,
            (200, Some(len), None) => self.from == 0 && self.to == len.saturating_sub(1),
            (206, Some(len), Some(r)) if r.from < len => {
                self.from == r.from && self.to == r.to.unwrap_or(len - 1).min(len - 1) && self.to >= self.from && self.to < len
            }
            _ => false,
        }
    }
}

/// Parses a player's Range header into the ask's inclusive range. Invalid or multi-part ranges ask for the whole.
fn range_header(value: Option<&str>) -> Option<MediaRange> {
    let raw = value?.trim();
    let (unit, rest) = raw.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") || rest.contains(',') { return None; }
    let (first, last) = rest.trim().split_once('-')?;
    if first.is_empty() { return None; }
    let from = first.parse::<u64>().ok()?;
    let to = if last.is_empty() { None } else { Some(last.parse::<u64>().ok().filter(|t| *t >= from)?) };
    Some(MediaRange { from, to })
}

/// Content-Range header value for a part.
fn content_range(head: &MediaHead) -> String {
    match head.length {
        Some(len) => format!("bytes {}-{}/{len}", head.from, head.to),
        None => format!("bytes {}-{}/*", head.from, head.to),
    }
}

fn frame_bytes<T: Serialize>(v: &T) -> Vec<u8> {
    let Ok(body) = serde_json::to_vec(v) else { return Vec::new() };
    if body.is_empty() || body.len() > MOST { return Vec::new(); }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty frame")); }
    w.write_all(bytes).await?;
    w.flush().await
}

/// Finishes a stream and waits, within `within`, until the other side has the bytes; closing a connection at once would lose them.
async fn finish_stream(send: &mut SendStream, within: Duration) -> io::Result<()> {
    send.finish().map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the stream was already closed"))?;
    match tokio::time::timeout(within, send.stopped()).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "the last frame was not read in time")),
    }
}

/// Writes one last frame and gives the other side [LAST_WAIT] in all to receive it.
async fn write_last(send: &mut SendStream, bytes: &[u8]) -> io::Result<()> {
    let deadline = Instant::now() + LAST_WAIT;
    write_frame(send, bytes).await?;
    finish_stream(send, deadline.saturating_duration_since(Instant::now())).await
}

async fn read_frame<R: AsyncRead + Unpin>(r: &mut R, most: usize) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_be_bytes(len) as usize;
    if n == 0 || n > most { return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large")); }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).await?;
    Ok(Some(body))
}

/// One iroh endpoint and its runtime thread, made when a room opens and closed with it.
struct Net {
    end: Endpoint,
    handle: tokio::runtime::Handle,
    stop: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    stopped: Arc<AtomicBool>,
}

impl Net {
    fn start(relay: RelayMode, online: bool) -> Result<Arc<Net>, String> {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(Endpoint, tokio::runtime::Handle), String>>();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_thread = stopped.clone();
        let thread = std::thread::Builder::new().name("rooms".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                let _ = ready_tx.send(Err("couldn't start the room runtime".into()));
                stopped_thread.store(true, Ordering::SeqCst);
                return;
            };
            rt.block_on(async move {
                let mut b = Endpoint::builder(presets::Minimal).alpns(vec![ALPN.to_vec()]).relay_mode(relay);
                if std::env::var_os("JASKTV_RELAY_ONLY").is_some() { b = b.clear_ip_transports(); }
                let end = match b.bind().await {
                    Ok(e) => e,
                    Err(e) => { let _ = ready_tx.send(Err(e.to_string())); return; }
                };
                if online { let _ = tokio::time::timeout(Duration::from_secs(3), end.online()).await; }
                if ready_tx.send(Ok((end.clone(), tokio::runtime::Handle::current()))).is_err() { return; }
                let _ = stop_rx.await;
                end.close().await;
            });
            stopped_thread.store(true, Ordering::SeqCst);
        }).map_err(|e| e.to_string())?;
        let got = match ready_rx.recv() {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => { let _ = thread.join(); return Err(e); }
            Err(_) => { let _ = thread.join(); return Err("couldn't start the room endpoint".into()); }
        };
        Ok(Arc::new(Net {
            end: got.0,
            handle: got.1,
            stop: Mutex::new(Some(stop_tx)),
            thread: Mutex::new(Some(thread)),
            stopped,
        }))
    }

    fn signal_close(&self) {
        if let Some(tx) = self.stop.lock().unwrap_or_else(|e| e.into_inner()).take() { let _ = tx.send(()); }
    }

    fn stop_join(&self) {
        self.signal_close();
        if let Some(t) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() { let _ = t.join(); }
    }

    #[cfg(test)]
    fn is_stopped(&self) -> bool { self.stopped.load(Ordering::SeqCst) }

    /// The endpoint's current address, read each time so a changed network or a relay learned after startup is used.
    fn addr(&self) -> EndpointAddr { self.end.addr() }

    fn run<T: Send + 'static>(&self, f: impl std::future::Future<Output = T> + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        self.handle.spawn(async move { let _ = tx.send(f.await); });
        rx.recv().expect("the room runtime answered")
    }
}

impl Drop for Net {
    fn drop(&mut self) { self.signal_close(); }
}

/// What a frame replaces in a connection's queue: a newer view or playback makes the older one pointless.
fn down_kind(d: &Down) -> u8 {
    match d { Down::View(_) => 1, Down::Playback(_) => 2, Down::React { .. } => 4, _ => 0 }
}

fn up_kind(u: &Up) -> u8 {
    match u { Up::Has(_) => 1, _ => 0 }
}

struct Queued { kind: u8, bytes: Vec<u8> }

/// One connection's bounded outbound queue: newest state replaces superseded state and overflow closes the peer; a
/// frame is only dropped when a write to the peer itself blocks past its deadline.
struct Outbox {
    inner: Mutex<OutboxInner>,
    wake: tokio::sync::Notify,
}

struct OutboxInner {
    queue: VecDeque<Queued>,
    bytes: usize,
    closed: bool,
    drop_now: bool,
}

enum Next { Frame(Vec<u8>), Finish, Drop }

impl Outbox {
    fn new() -> Arc<Outbox> {
        Arc::new(Outbox {
            inner: Mutex::new(OutboxInner { queue: VecDeque::new(), bytes: 0, closed: false, drop_now: false }),
            wake: tokio::sync::Notify::new(),
        })
    }

    fn take_kind(i: &mut OutboxInner, kind: u8) {
        let queue = std::mem::take(&mut i.queue);
        for q in queue {
            if q.kind == kind { i.bytes = i.bytes.saturating_sub(q.bytes.len()); } else { i.queue.push_back(q); }
        }
    }

    /// Queues a frame within the byte budget. False means the connection should be closed.
    fn push(&self, kind: u8, bytes: Vec<u8>) -> bool {
        if bytes.is_empty() { return true; }
        let ok = {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if i.closed || bytes.len() > OUT_MOST {
                false
            } else {
                // A newer full view replaces every earlier state frame; a newer playback follows any queued view
                // so the guest never applies an older view over a newer playback.
                match kind {
                    1 => { Self::take_kind(&mut i, 1); Self::take_kind(&mut i, 2); }
                    2 => Self::take_kind(&mut i, 2),
                    4 => Self::take_kind(&mut i, 4),
                    _ => {}
                }
                if i.bytes.saturating_add(bytes.len()) > OUT_MOST {
                    i.closed = true;
                    i.drop_now = true;
                    i.queue.clear();
                    i.bytes = 0;
                    false
                } else {
                    i.bytes = i.bytes.saturating_add(bytes.len());
                    i.queue.push_back(Queued { kind, bytes });
                    true
                }
            }
        };
        self.wake.notify_one();
        ok
    }

    fn finish(&self) {
        let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !i.drop_now { i.closed = true; }
        drop(i);
        self.wake.notify_one();
    }

    fn drop_now(&self) {
        let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        i.closed = true;
        i.drop_now = true;
        i.queue.clear();
        i.bytes = 0;
        drop(i);
        self.wake.notify_one();
    }

    async fn next(&self) -> Next {
        loop {
            let notified = self.wake.notified();
            {
                let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(q) = i.queue.pop_front() {
                    i.bytes = i.bytes.saturating_sub(q.bytes.len());
                    return Next::Frame(q.bytes);
                }
                if i.closed { return if i.drop_now { Next::Drop } else { Next::Finish }; }
            }
            notified.await;
        }
    }
}

async fn writer_loop(mut send: SendStream, outbox: Arc<Outbox>, conn: Connection, closed: &'static [u8]) {
    loop {
        match outbox.next().await {
            Next::Frame(bytes) => {
                let wrote = tokio::time::timeout(OUT_WAIT, write_frame(&mut send, &bytes)).await;
                if !matches!(wrote, Ok(Ok(()))) {
                    outbox.drop_now();
                    let _ = conn.close(1u8.into(), b"slow");
                    return;
                }
            }
            Next::Finish => {
                let _ = finish_stream(&mut send, LAST_WAIT).await;
                let _ = conn.close(1u8.into(), closed);
                return;
            }
            Next::Drop => {
                let _ = conn.close(1u8.into(), closed);
                return;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GuestStatus {
    Waiting,
    Connecting,
    Joined,
    Reconnecting,
    Refused,
    Failed,
    Ended,
}

impl GuestStatus {
    fn name(self) -> &'static str {
        match self {
            GuestStatus::Waiting => "waiting",
            GuestStatus::Connecting => "connecting",
            GuestStatus::Joined => "joined",
            GuestStatus::Reconnecting => "reconnecting",
            GuestStatus::Refused => "refused",
            GuestStatus::Failed => "failed",
            GuestStatus::Ended => "ended",
        }
    }
}

#[derive(Clone)]
struct Knock {
    ask: String,
    user: String,
    name: String,
    /// The guest's claimed hello id, only to match the Auth frame; the seat id is assigned by the host.
    hello_id: String,
    id: String,
    device: String,
    secret: String,
    at: Instant,
}

#[derive(Clone)]
struct Admission {
    guest_secret: String,
    hello_id: String,
    id: String,
    name: String,
    device: String,
    /// The knock this answer belongs to, cleared once the guest connects and acknowledges it.
    ask: String,
    at: Instant,
}

struct Link {
    out: Arc<Outbox>,
    token: u64,
    conn: Connection,
}

/// A short-lived credential a guest may present to get its admitted seat back without a new knock.
#[derive(Clone)]
struct Resume {
    seat: String,
    name: String,
    device: String,
    /// True until the seat has said Hello, so a lost Hello can resume into the seat the host already let in.
    fresh: bool,
    /// A pending Ack or a lost connection has a deadline. A connected guest keeps its credential.
    active: bool,
    at: Instant,
}

impl Resume {
    fn valid(&self) -> bool { self.active || self.at.elapsed() < RESUME_FOR }
}

struct HostState {
    room: Room,
    host_id: String,
    code: String,
    /// Local clock milliseconds when the account server's room lifetime ends, never another device's clock.
    expires_at: Option<i64>,
    pending: HashMap<String, Knock>,
    admissions: HashMap<String, Admission>,
    resumes: HashMap<String, Resume>,
    conns: HashMap<String, Link>,
    next_token: u64,
    chat: Vec<Value>,
    reaction: Option<Value>,
    ended: bool,
    /// One seat-expiry timer is running for this host.
    sweep: bool,
    /// Send my stream: off unless the host turns it on, and good only for the item playing then.
    share: super::share::Share,
    /// Live pulls made for sharing, cancelled with the item or the switch.
    taps: super::share::Taps,
}

/// The immutable identity of the item sharing is granted for, never a URL, title or path.
fn share_item(media: Option<&Media>) -> Option<String> {
    media.map(Media::identity)
}

/// What the host can read for a guest: its own file, or a live channel pulled once. Anything else is refused plainly.
pub(super) fn host_source(media: &Media) -> Result<super::share::Source, Fail> {
    let key = media.ids.iter().find(|(k, _)| k == "key").map(|(_, v)| v.as_str());
    if let Some(key) = key {
        if let Some(id) = key.strip_prefix("own:") {
            let core = crate::share::core();
            let path = core.as_ref().and_then(|core| {
                core.media.as_ref().and_then(|m| m.file(id))
                    .or_else(|| core.library.as_ref().and_then(|l| l.file(id).map(|p| p.0)))
            });
            let Some(path) = path.filter(|p| std::fs::metadata(p).is_ok()) else {
                return Err(Fail::unavailable("That file isn't on this device to send."));
            };
            return Ok(super::share::Source::File(path));
        }
        if key.starts_with("live|") {
            return Ok(super::share::Source::Live(key.to_string()));
        }
    }
    Err(Fail::unavailable("Only your own files and live channels can be sent to the room."))
}

impl HostState {
    fn tick(&mut self, now: i64) -> Vec<(To, Down)> {
        let before = self.room.view().members;
        let outs = self.room.tick(now);
        let members = self.room.view().members;
        for gone in before.iter().filter(|m| !m.host && !members.iter().any(|n| n.id == m.id)) {
            self.share.left(&gone.id);
            self.resumes.retain(|_, r| r.seat != gone.id);
        }
        self.resumes.retain(|_, r| r.valid());
        outs
    }

    /// The host's player report: a changed item or playback generation also ends sharing and every live pull, in
    /// the same locked operation as the room change, so no route can leave a ticket alive.
    fn host_plays(&mut self, media: Media, playing: bool, at: i64, now: i64) -> Vec<(To, Down)> {
        let before = self.room.media_generation();
        let outs = self.room.host_plays(media, playing, at, now);
        if self.room.media_generation() != before {
            let item = share_item(self.room.view().playback.media.as_ref());
            let generation = self.room.media_generation();
            self.share.item_changed(item.as_deref(), generation);
            self.taps.cancel_all();
        }
        outs
    }
}

struct GuestState {
    /// The local id chosen in the handshake, never the authoritative seat the host assigns.
    id: String,
    name: String,
    device: String,
    code: String,
    status: GuestStatus,
    error: Option<String>,
    refusal: Option<String>,
    view: Option<View>,
    follower: Follower,
    waiting: bool,
    chat: Vec<Value>,
    reaction: Option<Value>,
    pending_secret: Option<String>,
    pending_ask: Option<String>,
    early: Option<(String, Option<String>)>,
    /// The authoritative seat id returned in the authenticated acknowledgement.
    seat: Option<String>,
    /// Credential and host address for a direct reconnect without another knock.
    resume: Option<String>,
    host_addr: Option<EndpointAddr>,
    conn: Option<Connection>,
    tx: Option<Arc<Outbox>>,
    conn_token: u64,
    /// One rejoin thread is running for this guest.
    rejoining: bool,
}

enum Me {
    Host(HostState),
    Guest(GuestState),
}

impl GuestState {
    /// Drops everything kept from a room that is no longer joined, so no stale view, chat or clock sync stays visible.
    fn clear_room(&mut self) {
        self.view = None;
        self.chat.clear();
        self.reaction = None;
        self.follower = Follower::new();
        self.waiting = false;
        self.pending_secret = None;
        self.pending_ask = None;
        self.early = None;
        self.seat = None;
        self.resume = None;
        self.host_addr = None;
        self.conn = None;
        self.tx = None;
    }
}

struct Shared {
    me: Me,
    rev: u64,
}

/// Take the ticket and the item from one view. A playback update can arrive before the sharing switch.
fn guest_grant(g: &GuestState) -> Option<MediaAsk> {
    if g.status != GuestStatus::Joined { return None; }
    let v = g.view.as_ref()?;
    if !v.sharing.on { return None; }
    let item = v.sharing.item.as_ref()?;
    if v.playback.media.as_ref()?.identity() != item.as_str() { return None; }
    Some(MediaAsk { ticket: v.sharing.ticket.clone()?, item: item.clone(), generation: v.sharing.generation, range: None })
}

/// The guest's one local address for the host's stream while sharing is on, with ranges only for a film.
fn guest_media(g: &GuestState) -> Option<Value> {
    let grant = guest_grant(g)?;
    let media = g.view.as_ref()?.playback.media.as_ref()?;
    let core = crate::share::core()?;
    let url = format!("{}/api/room/media?{}", core.link.local_url(), grant.query());
    Some(json!({ "url": url, "item": grant.item, "generation": grant.generation, "live": media.kind == super::state::Kind::Live, "ranges": media.kind != super::state::Kind::Live }))
}

/// One open room on this device: its endpoint, its role, and the state the local app reads.
struct Node {
    net: Arc<Net>,
    shared: Mutex<Shared>,
    cv: Condvar,
    /// Added to the host's room clock in tests, to reach the minute a gone seat is kept without waiting.
    offset: AtomicI64,
    #[cfg(test)]
    join_hook: Mutex<Option<Arc<dyn Fn(&str, &str) -> Result<String, Fail> + Send + Sync>>>,
    #[cfg(test)]
    fail_auth: AtomicBool,
    #[cfg(test)]
    fail_hello: AtomicBool,
    #[cfg(test)]
    resumed: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    rejoin_waits: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    rejoin_done_seen: AtomicBool,
    #[cfg(test)]
    dial_wake_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    #[cfg(test)]
    live_source: Mutex<Option<Arc<dyn Fn() -> io::Result<super::share::Upstream> + Send + Sync>>>,
    #[cfg(test)]
    fail_read: Mutex<Option<(PathBuf, u64)>>,
    #[cfg(test)]
    test_core: Mutex<Option<Arc<Core>>>,
}

struct AnswerPlan {
    ask: String,
    reply: Option<String>,
    admission: Option<(String, Admission)>,
}

/// Turns the account server's wall-clock expiry into this device's steady clock, capped at the server's twelve hours.
fn local_deadline(server_ms: i64) -> Option<i64> {
    if server_ms <= 0 { return Some(clock().saturating_add(ROOM_LIFE_MS)); }
    let wall = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let wall = i64::try_from(wall).unwrap_or(i64::MAX);
    let left = server_ms.saturating_sub(wall).clamp(0, ROOM_LIFE_MS);
    Some(clock().saturating_add(left))
}

/// Whether an endpoint address has a relay or direct route, not merely a node id.
fn has_route(addr: &EndpointAddr) -> bool {
    let Ok(v) = serde_json::to_value(addr) else { return false; };
    let Some(o) = v.as_object() else { return false; };
    o.iter().any(|(k, v)| match v {
        Value::Array(a) => !a.is_empty(),
        Value::String(s) => !s.is_empty() && (k.contains("relay") || k == "url"),
        Value::Object(m) => !m.is_empty(),
        _ => false,
    })
}

impl Node {
    fn host(net: Arc<Net>, id: &str, name: &str, device: &str, code: &str, expires_at: i64) -> Arc<Node> {
        let host = Member { id: id.into(), name: name.into(), host: true, here: true, has: Has::None, device: device.into() };
        let room = Room::new(id, code, host, clock());
        let node = Arc::new(Node {
            net,
            shared: Mutex::new(Shared {
                me: Me::Host(HostState {
                    room,
                    host_id: id.into(),
                    code: code.into(),
                    expires_at: local_deadline(expires_at),
                    pending: HashMap::new(),
                    admissions: HashMap::new(),
                    resumes: HashMap::new(),
                    conns: HashMap::new(),
                    next_token: 1,
                    chat: Vec::new(),
                    reaction: None,
                    ended: false,
                    sweep: false,
                    share: super::share::Share::new(id),
                    taps: super::share::Taps::new(),
                }),
                rev: 1,
            }),
            cv: Condvar::new(),
            offset: AtomicI64::new(0),
            #[cfg(test)]
            join_hook: Mutex::new(None),
            #[cfg(test)]
            fail_auth: AtomicBool::new(false),
            #[cfg(test)]
            fail_hello: AtomicBool::new(false),
            #[cfg(test)]
            resumed: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            rejoin_waits: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            rejoin_done_seen: AtomicBool::new(false),
            #[cfg(test)]
            dial_wake_hook: Mutex::new(None),
            #[cfg(test)]
            live_source: Mutex::new(None),
            #[cfg(test)]
            fail_read: Mutex::new(None),
            #[cfg(test)]
            test_core: Mutex::new(None),
        });
        node.start_accept();
        node.schedule_expiry();
        node
    }

    fn guest(net: Arc<Net>, id: &str, name: &str, device: &str, code: &str) -> Arc<Node> {
        Arc::new(Node {
            net,
            shared: Mutex::new(Shared {
                me: Me::Guest(GuestState {
                    id: id.into(),
                    name: name.into(),
                    device: device.into(),
                    code: code.into(),
                    status: GuestStatus::Waiting,
                    error: None,
                    refusal: None,
                    view: None,
                    follower: Follower::new(),
                    waiting: false,
                    chat: Vec::new(),
                    reaction: None,
                    pending_secret: None,
                    pending_ask: None,
                    early: None,
                    seat: None,
                    resume: None,
                    host_addr: None,
                    conn: None,
                    tx: None,
                    conn_token: 0,
                    rejoining: false,
                }),
                rev: 1,
            }),
            cv: Condvar::new(),
            offset: AtomicI64::new(0),
            #[cfg(test)]
            join_hook: Mutex::new(None),
            #[cfg(test)]
            fail_auth: AtomicBool::new(false),
            #[cfg(test)]
            fail_hello: AtomicBool::new(false),
            #[cfg(test)]
            resumed: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            rejoin_waits: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            rejoin_done_seen: AtomicBool::new(false),
            #[cfg(test)]
            dial_wake_hook: Mutex::new(None),
            #[cfg(test)]
            live_source: Mutex::new(None),
            #[cfg(test)]
            fail_read: Mutex::new(None),
            #[cfg(test)]
            test_core: Mutex::new(None),
        })
    }

    fn bump_locked(&self, s: &mut Shared) {
        s.rev = s.rev.wrapping_add(1);
        self.cv.notify_all();
    }

    /// Wakes anything resting on the room's state, without counting as a change.
    fn wake_waiters(&self) {
        let _s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        self.cv.notify_all();
    }

    fn bump(&self) {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.rev = s.rev.wrapping_add(1);
        drop(s);
        self.cv.notify_all();
    }

    fn now(&self) -> i64 { clock().saturating_add(self.offset.load(Ordering::Relaxed)) }

    #[cfg(test)]
    fn set_offset(&self, ms: i64) { self.offset.store(ms, Ordering::SeqCst); }

    #[cfg(test)]
    fn set_join_hook(&self, hook: Option<Arc<dyn Fn(&str, &str) -> Result<String, Fail> + Send + Sync>>) {
        *self.join_hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    #[cfg(test)]
    fn set_dial_wake_hook(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        *self.dial_wake_hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    #[cfg(test)]
    fn fail_read_after(&self, path: &Path, at: u64) {
        *self.fail_read.lock().unwrap_or_else(|e| e.into_inner()) = Some((path.to_path_buf(), at));
    }

    /// Drops a room that was replaced or cleared: a guest stops reconnecting and its endpoint closes.
    fn abandon(&self) {
        let guest = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            match &mut s.me {
                Me::Guest(g) => {
                    g.status = GuestStatus::Ended;
                    g.clear_room();
                    g.rejoining = false;
                    true
                }
                Me::Host(_) => false,
            }
        };
        self.bump();
        if guest { self.net.signal_close(); }
    }

    fn active(&self) -> bool {
        self.expire_if_due();
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        match &s.me {
            Me::Host(h) => !h.ended,
            Me::Guest(g) => matches!(g.status, GuestStatus::Waiting | GuestStatus::Connecting | GuestStatus::Joined),
        }
    }

    fn schedule_expiry(self: &Arc<Self>) {
        let deadline = {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            match &s.me { Me::Host(h) if !h.ended => h.expires_at, _ => None }
        };
        let Some(deadline) = deadline else { return; };
        let wait = deadline.saturating_sub(self.now()).max(0) as u64;
        let node = self.clone();
        self.net.handle.spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            node.expire_if_due();
        });
    }

    /// Ends a host room whose account lifetime has run out, telling guests and closing every route out of it.
    fn expire_if_due(&self) -> bool {
        let due = {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            match &s.me { Me::Host(h) => !h.ended && h.expires_at.is_some_and(|e| self.now() >= e), _ => false }
        };
        if !due { return false; }
        let links = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { return false; };
            if h.ended || !h.expires_at.is_some_and(|e| self.now() >= e) { return false; }
            h.ended = true;
            h.share.ended();
            h.taps.cancel_all();
            let _ = h.room.end();
            h.chat.clear();
            h.reaction = None;
            h.pending.clear();
            h.admissions.clear();
            h.resumes.clear();
            let links: Vec<Link> = h.conns.drain().map(|(_, l)| l).collect();
            self.bump_locked(&mut s);
            links
        };
        let wait = if end_host_links(links) { LAST_WAIT } else { Duration::from_millis(150) };
        let net = self.net.clone();
        self.net.handle.spawn(async move {
            tokio::time::sleep(wait).await;
            net.signal_close();
        });
        true
    }

    #[cfg(test)]
    fn set_expires_in(&self, ms: i64) {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Me::Host(h) = &mut s.me { h.expires_at = Some(self.now().saturating_add(ms)); }
    }

    fn is_host(&self) -> bool {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        matches!(&s.me, Me::Host(_))
    }

    fn snapshot(&self) -> Value {
        self.expire_if_due();
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        match &s.me {
            Me::Host(h) => {
                let view = (!h.ended).then(|| h.room.view());
                let mut knocks: Vec<&Knock> = h.pending.values().filter(|k| k.at.elapsed() < KEEP_PENDING).collect();
                knocks.sort_by(|a, b| a.ask.cmp(&b.ask));
                let knocks: Vec<Value> = knocks.iter().map(|k| json!({
                    "ask": k.ask.clone(), "from": { "user": k.user.clone(), "name": k.name.clone() }, "device": k.device.clone(),
                })).collect();
                json!({
                    "open": !h.ended, "ended": h.ended, "role": "host", "you": h.host_id.clone(), "code": h.code.clone(),
                    "state": if h.ended { "ended" } else { "joined" }, "view": view, "knocks": knocks,
                    "chat": h.chat.clone(), "reaction": h.reaction.clone(), "rev": s.rev,
                    "share": h.share.view(Instant::now()),
                })
            }
            Me::Guest(g) => {
                let in_room = matches!(g.status, GuestStatus::Joined | GuestStatus::Reconnecting);
                let wanted = in_room.then(|| g.follower.wanted_while(clock(), 0, g.waiting).map(|(playing, at)| json!({ "playing": playing, "atMs": at }))).flatten();
                let open = matches!(g.status, GuestStatus::Waiting | GuestStatus::Connecting | GuestStatus::Joined | GuestStatus::Reconnecting);
                let live_media = in_room.then(|| guest_media(g)).flatten();
                json!({
                    "open": open, "ended": g.status == GuestStatus::Ended, "role": "guest", "you": g.seat.clone().unwrap_or_else(|| g.id.clone()), "code": g.code.clone(),
                    "state": g.status.name(), "view": if in_room { g.view.clone() } else { None },
                    "sync": wanted, "chat": g.chat.clone(), "reaction": g.reaction.clone(), "refusal": g.refusal.clone(),
                    "error": g.error.clone(), "media": live_media, "rev": s.rev,
                })
            }
        }
    }

    fn start_accept(self: &Arc<Self>) {
        let node = self.clone();
        let end = self.net.end.clone();
        self.net.handle.spawn(async move {
            while let Some(incoming) = end.accept().await {
                let n = node.clone();
                tokio::spawn(async move {
                    let Ok(Ok(conn)) = tokio::time::timeout(WITHIN, async { incoming.await }).await else { return; };
                    host_conn(n, conn).await;
                });
            }
        });
    }

    /// A live `t:"room"` frame from the account server: a knock for the host, an answer for a waiting guest.
    fn heard(self: &Arc<Self>, text: &str) {
        let Ok(v) = serde_json::from_str::<Value>(text) else { return; };
        if v["t"] != "room" { return; }
        match v["what"].as_str() {
            Some("knock") => self.host_heard_knock(&v),
            Some("answer") => self.guest_heard_answer(&v),
            _ => {}
        }
    }

    fn host_heard_knock(self: &Arc<Self>, v: &Value) {
        self.expire_if_due();
        let Some(ask) = v["ask"].as_str().filter(|a| !a.is_empty() && a.len() <= 256).map(str::to_string) else { return; };
        let Some(hello_text) = v["hello"].as_str().filter(|h| h.len() <= HELLO_MOST) else { return; };
        let Ok(hello) = serde_json::from_str::<Hello>(hello_text) else { return; };
        if !valid_secret(&hello.secret) || !valid_id(&hello.id) { return; }
        let code = v["code"].as_str().unwrap_or("");
        let user = clean(v["from"]["user"].as_str().unwrap_or(""), 80);
        if user.is_empty() { return; }
        let name = {
            let n = clean(v["from"]["name"].as_str().unwrap_or(""), 60);
            if n.is_empty() { "Someone".into() } else { n }
        };
        let device = clean(&hello.device, 40);
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return; };
        // Its own seat is never given away, and a guest cannot choose one: the account user's hash picks it.
        let seat = assigned_seat(&h.host_id, code, &user);
        if hello.id == h.host_id || seat == h.host_id { return; }
        if h.ended || code != h.code.as_str() || h.pending.contains_key(&ask) { return; }
        h.pending.retain(|_, k| k.at.elapsed() < KEEP_PENDING);
        // A newer knock from the same seat supersedes its older requests and any old answer to them.
        h.pending.retain(|_, k| k.id != seat);
        h.admissions.retain(|_, a| a.id != seat);
        h.resumes.retain(|_, r| r.valid());
        if h.pending.len() >= MOST_PENDING { return; }
        h.pending.insert(ask.clone(), Knock { ask, user, name, hello_id: hello.id, id: seat, device, secret: hello.secret, at: Instant::now() });
        self.bump_locked(&mut s);
    }

    fn guest_heard_answer(self: &Arc<Self>, v: &Value) {
        let Some(ask) = v["ask"].as_str().filter(|a| !a.is_empty() && a.len() <= 256) else { return; };
        let reply = if v["reply"].is_null() { None } else if let Some(r) = v["reply"].as_str().filter(|r| r.len() <= HELLO_MOST) { Some(r.to_string()) } else { return; };
        let mut matched = false;
        let mut early = false;
        {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(g) = &mut s.me else { return; };
            if matches!(g.status, GuestStatus::Ended | GuestStatus::Refused | GuestStatus::Failed) { return; }
            if g.pending_ask.as_deref() == Some(ask) { matched = true; }
            else if g.pending_ask.is_none() && g.pending_secret.is_some() {
                g.early = Some((ask.to_string(), reply.clone()));
                early = true;
                self.bump_locked(&mut s);
            }
        }
        if early { return; }
        if matched { self.accept_answer(ask, reply.as_deref()); }
    }

    fn set_ask(self: &Arc<Self>, ask: &str) {
        let early = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(g) = &mut s.me else { return; };
            if g.pending_ask.is_some() { return; }
            g.pending_ask = Some(ask.to_string());
            let early = g.early.take();
            if early.is_some() { self.bump_locked(&mut s); }
            early
        };
        if let Some((a, r)) = early {
            if a == ask { self.accept_answer(&a, r.as_deref()); }
        }
    }

    fn accept_answer(self: &Arc<Self>, ask: &str, reply: Option<&str>) {
        enum Go { Refused, Failed, Dial(EndpointAddr, String, String) }
        let go = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(g) = &mut s.me else { return; };
            if g.pending_ask.as_deref() != Some(ask) { return; }
            g.pending_ask = None;
            let Some(guest_secret) = g.pending_secret.take() else { return; };
            let go = match reply {
                None => {
                    g.status = GuestStatus::Refused;
                    g.error = Some("The host didn't let you in.".into());
                    g.clear_room();
                    Go::Refused
                }
                Some(text) => match serde_json::from_str::<Reply>(text) {
                    Ok(r) if valid_secret(&r.secret) => {
                        g.status = GuestStatus::Connecting;
                        g.error = None;
                        g.host_addr = Some(r.addr.clone());
                        Go::Dial(r.addr, guest_secret, r.secret)
                    }
                    _ => {
                        g.status = GuestStatus::Failed;
                        g.error = Some("The host's answer was unreadable.".into());
                        g.clear_room();
                        Go::Failed
                    }
                },
            };
            self.bump_locked(&mut s);
            go
        };
        match go {
            Go::Refused | Go::Failed => self.net.signal_close(),
            Go::Dial(addr, guest_secret, reply_secret) => {
                let node = self.clone();
                self.net.handle.spawn(async move { guest_dial(node, addr, guest_secret, reply_secret).await; });
            }
        }
    }

    fn make_hello(self: &Arc<Self>) -> Result<String, Fail> { self.make_hello_with(false) }

    fn make_retry_hello(self: &Arc<Self>) -> Result<String, Fail> { self.make_hello_with(true) }

    fn make_hello_with(&self, retry: bool) -> Result<String, Fail> {
        let secret = jasktv_engine::random_hex(24);
        let addr = self.net.addr();
        if !has_route(&addr) { return Err(Fail::server("No room route is available on this network.")); }
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Guest(g) = &mut s.me else { return Err(Fail::forbidden("Only a guest joins a code.")); };
        g.pending_secret = Some(secret.clone());
        g.pending_ask = None;
        g.early = None;
        if !retry {
            g.status = GuestStatus::Waiting;
            g.error = None;
            g.refusal = None;
        }
        let hello = Hello { addr, secret, id: g.id.clone(), device: g.device.clone(), resume: g.resume.clone() };
        let text = serde_json::to_string(&hello).map_err(|_| Fail::server("Couldn't prepare the join."))?;
        if text.len() > HELLO_MOST { return Err(Fail::bad("This device's room address is too long to pass on.")); }
        if !retry { self.bump_locked(&mut s); }
        Ok(text)
    }

    fn clear_rejoining(self: &Arc<Self>) {
        let again = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Me::Guest(g) = &mut s.me {
                g.rejoining = false;
                g.status == GuestStatus::Reconnecting
            } else { false }
        };
        if again { self.begin_rejoin(); }
    }

    fn begin_rejoin(self: &Arc<Self>) {
        let start = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            match &mut s.me {
                Me::Guest(g) if g.status == GuestStatus::Reconnecting && !g.rejoining => { g.rejoining = true; true }
                _ => false,
            }
        };
        if !start { return; }
        let n2 = self.clone();
        if std::thread::Builder::new().name("room-rejoin".into()).spawn(move || rejoin(n2)).is_err() {
            self.give_up_rejoin("Couldn't get back into the room.");
        }
    }

    fn give_up_rejoin(&self, why: &str) {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Me::Guest(g) = &mut s.me {
            if g.status == GuestStatus::Reconnecting {
                g.status = GuestStatus::Failed;
                g.error = Some(why.into());
                g.clear_room();
                g.rejoining = false;
                self.bump_locked(&mut s);
                self.net.signal_close();
            }
        }
    }

    fn rejoin_request(&self, code: &str, hello: &str) -> Result<String, Fail> {
        #[cfg(test)]
        {
            let hook = self.join_hook.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(hook) = hook {
                let ask = hook(code, hello)?;
                if ask.is_empty() || ask.len() > 256 { return Err(Fail::server("The join answer had no request.")); }
                return Ok(ask);
            }
        }
        let core = crate::share::core().ok_or_else(Fail::unauth)?;
        account_join(&core, code, hello)
    }

    /// Waits for the answer to a rejoin knock, waking on every change of state. True when it is no longer reconnecting.
    fn wait_rejoin(&self, ask: &str, until: Instant) -> bool {
        loop {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(g) = &s.me else { return true; };
            if g.status != GuestStatus::Reconnecting { return true; }
            if g.pending_ask.as_deref() != Some(ask) { return true; }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() { return false; }
            let _ = self.cv.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn ensure_tick(self: &Arc<Self>) {
        let start = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { return; };
            if h.ended || h.sweep || !h.room.view().members.iter().any(|m| !m.here) { false } else { h.sweep = true; true }
        };
        if !start { return; }
        let node = self.clone();
        self.net.handle.spawn(async move {
            let mut wait = AWAY_AFTER;
            loop {
                tokio::time::sleep(wait).await;
                let (outs, again) = {
                    let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
                    let Me::Host(h) = &mut s.me else { return; };
                    if h.ended { h.sweep = false; return; }
                    let outs = h.tick(node.now());
                    let again = h.room.view().members.iter().any(|m| !m.here);
                    if !again { h.sweep = false; }
                    (outs, again)
                };
                deliver_host(&node, outs);
                if !again { break; }
                wait = RETICK;
            }
        });
    }

    fn disconnect(&self) {
        let conn = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            match &mut s.me {
                Me::Guest(g) => g.conn.take(),
                _ => None,
            }
        };
        if let Some(c) = conn { c.close(1u8.into(), b"drop"); }
    }

    fn fail_guest(self: &Arc<Self>, why: &str) {
        let retry = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Me::Guest(g) = &mut s.me {
                if matches!(g.status, GuestStatus::Ended | GuestStatus::Refused | GuestStatus::Failed) { false } else {
                    g.conn = None;
                    g.tx = None;
                    g.status = GuestStatus::Reconnecting;
                    g.waiting = false;
                    g.error = Some(why.into());
                    self.bump_locked(&mut s);
                    true
                }
            } else { false }
        };
        if retry { self.begin_rejoin(); }
    }

    fn plan_answer(&self, ask: &str, allow: bool) -> Result<AnswerPlan, Fail> {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("Only the host answers a knock.")); };
        if h.ended { return Err(Fail::conflict("The room has ended.")); }
        let Some(k) = h.pending.get(ask) else { return Err(Fail::not_found("That request has gone.")); };
        if k.at.elapsed() >= KEEP_PENDING {
            h.pending.remove(ask);
            return Err(Fail::not_found("That request has gone."));
        }
        if !allow { return Ok(AnswerPlan { ask: ask.into(), reply: None, admission: None }); }
        let addr = self.net.addr();
        if !has_route(&addr) { return Err(Fail::server("No room route is available on this network.")); }
        let secret = jasktv_engine::random_hex(24);
        let reply = Reply { addr, secret: secret.clone() };
        let text = serde_json::to_string(&reply).map_err(|_| Fail::server("Couldn't prepare the answer."))?;
        if text.len() > HELLO_MOST { return Err(Fail::server("The room's address is too long to pass on.")); }
        let adm = Admission {
            guest_secret: k.secret.clone(),
            hello_id: k.hello_id.clone(),
            id: k.id.clone(),
            name: k.name.clone(),
            device: k.device.clone(),
            ask: k.ask.clone(),
            at: Instant::now(),
        };
        Ok(AnswerPlan { ask: ask.into(), reply: Some(text), admission: Some((secret, adm)) })
    }

    /// Makes the reply secret valid before the account server passes it to the guest, who may dial at once.
    fn reserve_answer(&self, plan: &AnswerPlan) -> Result<(), Fail> {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("Only the host answers a knock.")); };
        if h.ended { return Err(Fail::conflict("The room has ended.")); }
        h.resumes.retain(|_, r| r.valid());
        if let Some((secret, adm)) = &plan.admission {
            h.admissions.retain(|_, a| a.at.elapsed() < KEEP_PENDING);
            if h.admissions.len() >= MOST_PENDING {
                if let Some(old) = h.admissions.iter().min_by_key(|(_, a)| a.at).map(|(k, _)| k.clone()) { h.admissions.remove(&old); }
            }
            h.admissions.insert(secret.clone(), adm.clone());
        }
        self.bump_locked(&mut s);
        Ok(())
    }

    fn unreserve_answer(&self, plan: &AnswerPlan) {
        if let Some((secret, _)) = &plan.admission {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Me::Host(h) = &mut s.me { h.admissions.remove(secret); }
            self.bump_locked(&mut s);
        }
    }

    fn finish_answer(&self, plan: AnswerPlan) {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Me::Host(h) = &mut s.me {
            h.pending.remove(&plan.ask);
            self.bump_locked(&mut s);
        }
    }

    #[cfg(test)]
    fn commit_answer(&self, plan: AnswerPlan) -> Result<(), Fail> {
        self.reserve_answer(&plan)?;
        self.finish_answer(plan);
        Ok(())
    }

    fn host_take(&self, up: Up) -> Result<Option<Vec<(To, Down)>>, Fail> {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("This device is a guest.")); };
        if h.ended { return Err(Fail::conflict("The room has ended.")); }
        let from = h.host_id.clone();
        let outs = h.room.take(&from, up, self.now());
        Ok(Some(outs))
    }

    fn send_up(&self, up: Up) -> Result<(), Fail> {
        let (tx, conn) = {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(g) = &s.me else { return Err(Fail::forbidden("This device is the host.")); };
            (g.tx.clone().ok_or_else(|| Fail::conflict("Not connected to the room yet."))?, g.conn.clone())
        };
        let bytes = frame_bytes(&up);
        if bytes.is_empty() { return Err(Fail::bad("That message is too long.")); }
        if !tx.push(up_kind(&up), bytes) {
            if let Some(c) = conn { c.close(1u8.into(), b"slow"); }
            return Err(Fail::conflict("Not connected to the room yet."));
        }
        Ok(())
    }

    fn play(&self, v: &Value) -> Result<(), Fail> {
        if let Some(has) = v["has"].as_str() {
            let has: Has = serde_json::from_value(json!(has)).map_err(|_| Fail::bad("Unknown has value."))?;
            return self.send_up(Up::Has(has));
        }
        if self.is_host() {
            let media_value = v.get("media").filter(|m| !m.is_null());
            let media: Option<Media> = match media_value {
                Some(m) => Some(serde_json::from_value(m.clone()).map_err(|_| Fail::bad("Expected a media description."))?),
                None => None,
            };
            let playing = v["playing"].as_bool().or_else(|| v["on"].as_bool()).ok_or_else(|| Fail::bad("Expected {playing} or {on}."))?;
            let outs = {
                let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("This device is a guest.")); };
                if h.ended { return Err(Fail::conflict("The room has ended.")); }
                let old = h.room.view().playback;
                let media = media.or(old.media).ok_or_else(|| Fail::bad("Nothing is playing yet."))?;
                let now = self.now();
                let at = v["atMs"].as_i64().or_else(|| v["at_ms"].as_i64()).unwrap_or_else(|| {
                    if old.playing { old.at_ms.saturating_add(now.saturating_sub(old.host_ms)) } else { old.at_ms }
                });
                let outs = h.host_plays(media, playing, at, now);
                self.bump_locked(&mut s);
                outs
            };
            deliver_host(self, outs);
        } else {
            let on = v["playing"].as_bool().or_else(|| v["on"].as_bool()).ok_or_else(|| Fail::bad("Expected {playing} or {on}."))?;
            {
                let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                let Me::Guest(g) = &mut s.me else { return Err(Fail::forbidden("This device is the host.")); };
                let _ = g.follower.asked_play(on, clock());
                self.bump_locked(&mut s);
            }
            self.send_up(Up::Play { on })?;
        }
        Ok(())
    }

    fn jump(&self, v: &Value) -> Result<(), Fail> {
        let at = v["atMs"].as_i64().or_else(|| v["at_ms"].as_i64()).ok_or_else(|| Fail::bad("Expected {atMs}."))?;
        if self.is_host() {
            let media_value = v.get("media").filter(|m| !m.is_null());
            let media: Option<Media> = match media_value {
                Some(m) => Some(serde_json::from_value(m.clone()).map_err(|_| Fail::bad("Expected a media description."))?),
                None => None,
            };
            let outs = {
                let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("This device is a guest.")); };
                if h.ended { return Err(Fail::conflict("The room has ended.")); }
                let old = h.room.view().playback;
                let media = media.or(old.media).ok_or_else(|| Fail::bad("Nothing is playing yet."))?;
                let outs = h.host_plays(media, old.playing, at, self.now());
                self.bump_locked(&mut s);
                outs
            };
            deliver_host(self, outs);
        } else {
            let up = {
                let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                let Me::Guest(g) = &mut s.me else { return Err(Fail::forbidden("This device is the host.")); };
                let up = g.follower.asked_jump(at, clock());
                self.bump_locked(&mut s);
                up
            };
            self.send_up(up)?;
        }
        Ok(())
    }

    fn chat(&self, text: &str) -> Result<(), Fail> {
        if text.trim().is_empty() || text.chars().count() > 500 { return Err(Fail::bad("Chat is one to 500 characters.")); }
        if self.is_host() {
            match self.host_take(Up::Chat { text: text.into() })? {
                Some(outs) if outs.iter().any(|(_, d)| matches!(d, Down::Chat { .. })) => deliver_host(self, outs),
                _ => return Err(Fail::bad("That message couldn't be sent.")),
            }
        } else {
            self.send_up(Up::Chat { text: text.into() })?;
        }
        Ok(())
    }

    fn react(&self, what: &str) -> Result<(), Fail> {
        if !matches!(what, "heart" | "laugh" | "wow" | "sad" | "clap" | "fire") { return Err(Fail::bad("Unknown reaction.")); }
        if self.is_host() {
            match self.host_take(Up::React { what: what.into() })? {
                Some(outs) if outs.iter().any(|(_, d)| matches!(d, Down::React { .. })) => deliver_host(self, outs),
                _ => return Err(Fail::bad("That reaction couldn't be sent.")),
            }
        } else {
            self.send_up(Up::React { what: what.into() })?;
        }
        Ok(())
    }

    fn set_host_only(&self, on: bool) -> Result<(), Fail> {
        let outs = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("Only the host can change who controls playback.")); };
            if h.ended { return Err(Fail::conflict("The room has ended.")); }
            let outs = h.room.set_host_only(on);
            self.bump_locked(&mut s);
            outs
        };
        deliver_host(self, outs);
        Ok(())
    }

    /// The guest's player is buffering (`on`): its target is held back as Follower::step's waiting does.
    fn set_waiting(&self, on: bool) -> Result<(), Fail> {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Me::Guest(g) = &mut s.me {
            if g.waiting != on {
                g.waiting = on;
                self.bump_locked(&mut s);
            }
        }
        Ok(())
    }

    /// The core this room belongs to; tests may give a host one of their own.
    fn core(&self) -> Option<Arc<Core>> {
        #[cfg(test)]
        if let Some(core) = self.test_core.lock().unwrap_or_else(|e| e.into_inner()).clone() { return Some(core); }
        crate::share::core()
    }

    fn set_sharing(&self, on: bool, up_bps: u64, fits: bool) -> Result<(), Fail> {
        let outs = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("Only the host can send their stream.")); };
            if h.ended { return Err(Fail::conflict("The room has ended.")); }
            if on {
                let media = h.room.view().playback.media.clone().ok_or_else(|| Fail::bad("Nothing is playing yet."))?;
                let item = media.identity();
                let generation = h.room.media_generation();
                let source = host_source(&media)?;
                if let super::share::Source::Live(key) = &source {
                    if self.core().is_some_and(|core| crate::api::live::configured_hls(&core, key)) {
                        return Err(Fail::unavailable("HLS channels can't be sent to the room."));
                    }
                }
                let path = match &source { super::share::Source::File(_) => "video", super::share::Source::Live(_) => "live" };
                let same = h.share.on() && h.share.item() == Some(item.as_str()) && h.share.generation() == generation
                    && h.share.source() == Some(&source) && h.share.ticket().is_some();
                if same {
                    // Said on again while already on for the same item: keep the ticket and every running stream.
                    let token = h.share.ticket().map(str::to_string);
                    let outs = h.room.set_sharing_with(true, up_bps, fits, token.as_deref(), Some(&item), generation);
                    if !outs.is_empty() { self.bump_locked(&mut s); }
                    outs
                } else {
                    // A line the app has measured seeds the upload figure; until then nobody is let in.
                    if up_bps > 0 && h.share.pace().bps(Instant::now()) == 0 {
                        h.share.sent((up_bps / 8).max(1), Duration::from_secs(1), Instant::now());
                    }
                    let token = h.share.enable_for(&item, path, generation, source);
                    h.taps.cancel_all();
                    let outs = h.room.set_sharing_with(true, up_bps, fits, Some(&token), Some(&item), generation);
                    self.bump_locked(&mut s);
                    outs
                }
            } else {
                h.share.disable();
                h.taps.cancel_all();
                let outs = h.room.set_sharing_with(false, 0, true, None, None, 0);
                self.bump_locked(&mut s);
                outs
            }
        };
        deliver_host(self, outs);
        Ok(())
    }

    /// Test hook: turns sharing on with a source chosen by the test, as set_sharing does after resolving the host's item.
    #[cfg(test)]
    fn set_sharing_source(&self, path: &str, source: super::share::Source) -> Result<(), Fail> {
        let outs = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("Only the host can send their stream.")); };
            if h.ended { return Err(Fail::conflict("The room has ended.")); }
            let media = h.room.view().playback.media.clone().ok_or_else(|| Fail::bad("Nothing is playing yet."))?;
            let item = media.identity();
            let generation = h.room.media_generation();
            let same = h.share.on() && h.share.item() == Some(item.as_str()) && h.share.generation() == generation
                && h.share.source() == Some(&source) && h.share.ticket().is_some();
            if same {
                Vec::new()
            } else {
                let token = h.share.enable_for(&item, path, generation, source);
                h.taps.cancel_all();
                let outs = h.room.set_sharing_with(true, 0, true, Some(&token), Some(&item), generation);
                self.bump_locked(&mut s);
                outs
            }
        };
        deliver_host(self, outs);
        Ok(())
    }

    fn end_room(&self) -> Result<(), Fail> {
        super::relay::close();
        let links = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("Only the host can end the room.")); };
            if h.ended { return Ok(()); }
            h.ended = true;
            h.share.ended();
            h.taps.cancel_all();
            let _ = h.room.end();
            h.chat.clear();
            h.reaction = None;
            h.pending.clear();
            h.admissions.clear();
            h.resumes.clear();
            let links: Vec<Link> = h.conns.drain().map(|(_, l)| l).collect();
            self.bump_locked(&mut s);
            links
        };
        let wait = if end_host_links(links) { LAST_WAIT } else { Duration::from_millis(150) };
        let net = self.net.clone();
        self.net.handle.spawn(async move {
            tokio::time::sleep(wait).await;
            net.signal_close();
        });
        Ok(())
    }

    fn leave_guest(&self) {
        let out = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let out = if let Me::Guest(g) = &mut s.me {
                let out = g.tx.clone();
                if let Some(tx) = &out { let _ = tx.push(up_kind(&Up::Bye), frame_bytes(&Up::Bye)); }
                g.status = GuestStatus::Ended;
                g.clear_room();
                g.rejoining = false;
                out
            } else { None };
            self.bump_locked(&mut s);
            out
        };
        if let Some(out) = out { out.finish(); }
        self.net.signal_close();
    }

    fn guest_down(&self, down: Down, pings: &Arc<Mutex<HashMap<u64, i64>>>) -> bool {
        let mut ended = false;
        let mut visible = !matches!(&down, Down::Pong { .. });
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Me::Guest(g) = &mut s.me {
            match down {
                Down::View(v) => {
                    if !matches!(g.status, GuestStatus::Ended | GuestStatus::Refused | GuestStatus::Failed) {
                        if g.status != GuestStatus::Joined { g.waiting = false; }
                        g.status = GuestStatus::Joined;
                        g.error = None;
                        g.refusal = None;
                    }
                    g.follower.playback(v.playback.clone());
                    g.view = Some(v);
                }
                Down::Playback(p) => {
                    g.follower.playback(p.clone());
                    if let Some(v) = &mut g.view { v.playback = p; }
                }
                Down::Chat { from, name, text, at } => {
                    if g.chat.len() >= CHAT_KEEP { g.chat.remove(0); }
                    g.chat.push(json!({ "from": from, "name": name, "text": text, "at": at }));
                }
                Down::React { from, name, what } => {
                    g.reaction = Some(json!({ "from": from, "name": name, "what": what, "at": clock() }));
                }
                Down::Pong { n, host_ms } => {
                    let sent = pings.lock().unwrap_or_else(|e| e.into_inner()).remove(&n);
                    if let Some(sent) = sent {
                        let now = clock();
                        let before = g.follower.wanted(now, 0);
                        g.follower.pong(n, sent, now, host_ms);
                        // A new clock estimate changes where the room wants the player, so wake long polls.
                        if g.follower.wanted(now, 0) != before { visible = true; }
                    }
                }
                Down::No { why } => {
                    g.follower.refused();
                    g.refusal = Some(match why { No::Full => "full", No::HostOnly => "host_only", No::Ended => "ended", No::Bad => "bad" }.into());
                    if matches!(why, No::Full | No::Ended) {
                        g.status = if matches!(why, No::Full) { GuestStatus::Refused } else { GuestStatus::Ended };
                        g.clear_room();
                    }
                }
                Down::End => {
                    g.status = GuestStatus::Ended;
                    g.refusal = None;
                    g.error = None;
                    g.clear_room();
                    ended = true;
                }
            }
        }
        if visible { self.bump_locked(&mut s); }
        ended
    }

    #[cfg(test)]
    fn shutdown_for_test(&self) { self.net.stop_join(); }

    fn snapshot_for_wait(&self, since: u64, deadline: Instant) -> Option<Value> {
        loop {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if s.rev != since || Instant::now() >= deadline {
                drop(s);
                return Some(self.snapshot());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { drop(s); return Some(self.snapshot()); }
            let _ = self.cv.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner());
        }
    }
}

async fn guest_dial(node: Arc<Node>, addr: EndpointAddr, guest_secret: String, reply_secret: String) {
    guest_dial_with(node, addr, guest_secret, reply_secret, None).await;
}

async fn guest_dial_with(node: Arc<Node>, addr: EndpointAddr, guest_secret: String, reply_secret: String, resume: Option<String>) {
    let end = node.net.end.clone();
    let Ok(Ok(conn)) = tokio::time::timeout(WITHIN, end.connect(addr.clone(), ALPN)).await else { node.fail_guest("Couldn't reach the host."); return; };
    let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(WITHIN, conn.open_bi()).await else { node.fail_guest("Couldn't open a room stream."); return; };
    let (id, name, device) = {
        let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Guest(g) = &s.me else { return; };
        (g.id.clone(), g.name.clone(), g.device.clone())
    };
    let had_resume = resume.is_some();
    let auth = Auth { guest: guest_secret, reply: reply_secret, id, resume };
    let auth_bytes = frame_bytes(&auth);
    let wrote = matches!(tokio::time::timeout(WITHIN, write_frame(&mut send, &auth_bytes)).await, Ok(Ok(())));
    let auth_ok = {
        #[cfg(test)]
        let forced = node.fail_auth.load(Ordering::SeqCst);
        #[cfg(not(test))]
        let forced = false;
        wrote && !forced
    };
    if !auth_ok {
        let _ = conn.close(1u8.into(), b"handshake");
        node.fail_guest("Couldn't send the room handshake.");
        return;
    }
    let ack = match tokio::time::timeout(WITHIN, read_frame(&mut recv, HELLO_MOST)).await {
        Ok(Ok(Some(bytes))) => serde_json::from_slice::<Ack>(&bytes).ok(),
        _ => None,
    };
    let refused = ack.as_ref().is_some_and(|a| !a.ok);
    let Some(ack) = ack.filter(|a| a.ok) else {
        // Only the host's own no retires the credential; a missing or garbled answer may be a dropped path and can be tried again.
        if had_resume && refused {
            let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Me::Guest(g) = &mut s.me { g.resume = None; g.host_addr = None; }
        }
        let _ = conn.close(1u8.into(), b"refused");
        node.fail_guest("The host didn't accept the connection.");
        return;
    };
    let out = Outbox::new();
    {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Guest(g) = &mut s.me else { return; };
        if matches!(g.status, GuestStatus::Ended | GuestStatus::Refused | GuestStatus::Failed) {
            drop(s);
            let _ = conn.close(1u8.into(), b"gone");
            return;
        }
        if !ack.seat.is_empty() { g.seat = Some(ack.seat); }
        if !ack.resume.is_empty() { g.resume = Some(ack.resume); }
        g.host_addr = Some(addr);
    }
    let writer = tokio::spawn(writer_loop(send, out.clone(), conn.clone(), b"gone"));
    let token = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Guest(g) = &mut s.me else { return; };
        if matches!(g.status, GuestStatus::Ended | GuestStatus::Refused | GuestStatus::Failed) {
            None
        } else {
            g.conn_token = g.conn_token.wrapping_add(1);
            let token = g.conn_token;
            g.conn = Some(conn.clone());
            g.tx = Some(out.clone());
            node.bump_locked(&mut s);
            Some(token)
        }
    };
    // The room ended while this was on its way.
    let Some(token) = token else {
        out.drop_now();
        let _ = conn.close(1u8.into(), b"gone");
        writer.abort();
        let _ = tokio::time::timeout(LAST_WAIT, writer).await;
        return;
    };
    let queued = out.push(0, frame_bytes(&Up::Hello { name, device }));
    let hello_sent = {
        #[cfg(test)]
        let forced = node.fail_hello.load(Ordering::SeqCst);
        #[cfg(not(test))]
        let forced = false;
        queued && !forced
    };
    if !hello_sent {
        out.drop_now();
        let _ = conn.close(1u8.into(), b"gone");
        writer.abort();
        let _ = tokio::time::timeout(LAST_WAIT, writer).await;
        node.fail_guest("Couldn't say hello to the host.");
        return;
    }
    let pings = Arc::new(Mutex::new(HashMap::new()));
    let ping_out = out.clone();
    let ping_pings = pings.clone();
    let ping_conn = conn.clone();
    let ping_task = node.net.handle.spawn(async move {
        let mut n = 0u64;
        let mut due = clock();
        let mut credit = 0i64;
        let mut sent_credit: HashMap<u64, i64> = HashMap::new();
        loop {
            let now = clock();
            // Lateness of our own wake-up is not the host being silent.
            credit = credit.saturating_add(now.saturating_sub(due).max(0));
            let limit = HEARTBEAT.as_millis() as i64;
            let (overdue, live_ids) = {
                let p = ping_pings.lock().unwrap_or_else(|e| e.into_inner());
                (ping_overdue(&p, &sent_credit, credit, now, limit), p.keys().copied().collect::<Vec<_>>())
            };
            sent_credit.retain(|id, _| live_ids.contains(id));
            if overdue {
                // Pongs may already be waiting behind a late wake-up; let the reader take them before closing.
                tokio::time::sleep(PING_EVERY / 2).await;
                let again = clock();
                let still = {
                    let p = ping_pings.lock().unwrap_or_else(|e| e.into_inner());
                    ping_overdue(&p, &sent_credit, credit, again, limit)
                };
                if still {
                    let _ = ping_conn.close(1u8.into(), b"silent");
                    break;
                }
            }
            let sent = {
                let mut p = ping_pings.lock().unwrap_or_else(|e| e.into_inner());
                if p.len() < PING_KEEP {
                    n += 1;
                    p.insert(n, clock());
                    sent_credit.insert(n, credit);
                    true
                } else {
                    false
                }
            };
            if sent && !ping_out.push(3, frame_bytes(&Up::Ping { n })) {
                let _ = ping_conn.close(1u8.into(), b"slow");
                break;
            }
            due = clock().saturating_add(PING_EVERY.as_millis() as i64);
            tokio::time::sleep(PING_EVERY).await;
        }
    });
    let mut ended = false;
    loop {
        let Ok(Some(bytes)) = read_frame(&mut recv, MOST).await else { break; };
        let Ok(down) = serde_json::from_slice::<Down>(&bytes) else { break; };
        if node.guest_down(down, &pings) { ended = true; break; }
    }
    ping_task.abort();
    let _ = ping_task.await;
    let close = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Guest(g) = &mut s.me else { return; };
        let mut close = false;
        if g.conn_token == token {
            g.conn = None;
            g.tx = None;
            if matches!(g.status, GuestStatus::Ended | GuestStatus::Refused | GuestStatus::Failed) {
                close = true;
            } else {
                g.status = GuestStatus::Reconnecting;
                g.waiting = false;
            }
            node.bump_locked(&mut s);
        }
        close
    };
    let _ = conn.close(1u8.into(), if ended { b"ended" } else { b"gone" });
    out.drop_now();
    writer.abort();
    let _ = tokio::time::timeout(LAST_WAIT, writer).await;
    if close { node.net.signal_close(); } else { node.begin_rejoin(); }
}

/// Tries to come back into the same room under the same seat for [REJOIN_FOR], using a direct resume when possible.
fn rejoin(node: Arc<Node>) {
    let deadline = Instant::now() + REJOIN_FOR;
    loop {
        let (status, code, direct) = {
            let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(g) = &s.me else { return; };
            #[cfg(test)]
            let hook = node.join_hook.lock().unwrap_or_else(|e| e.into_inner()).is_some();
            #[cfg(not(test))]
            let hook = false;
            let direct = (!hook).then(|| g.host_addr.clone().zip(g.resume.clone())).flatten();
            (g.status, g.code.clone(), direct)
        };
        if status != GuestStatus::Reconnecting { node.clear_rejoining(); return; }
        if Instant::now() >= deadline { node.give_up_rejoin("Couldn't get back into the room."); return; }
        if let Some((addr, resume)) = direct {
            // Set before the wake, and checked under the lock the wake takes, so a waiter never sleeps through the dial's end.
            let done = Arc::new(AtomicBool::new(false));
            let n2 = node.clone();
            let wake = node.clone();
            let dialed = done.clone();
            let handle = node.net.handle.spawn(async move {
                guest_dial_with(n2, addr, String::new(), String::new(), Some(resume)).await;
                dialed.store(true, Ordering::SeqCst);
                wake.wake_waiters();
                #[cfg(test)]
                {
                    let hook = wake.dial_wake_hook.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if let Some(hook) = hook { hook(); }
                }
            });
            loop {
                let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
                let status = match &s.me { Me::Guest(g) => g.status, _ => GuestStatus::Ended };
                if status != GuestStatus::Reconnecting { drop(s); node.clear_rejoining(); return; }
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    drop(s);
                    handle.abort();
                    node.give_up_rejoin("Couldn't get back into the room.");
                    return;
                }
                if done.load(Ordering::SeqCst) || handle.is_finished() {
                    #[cfg(test)]
                    node.rejoin_done_seen.store(true, Ordering::SeqCst);
                    drop(s);
                    let wait = REJOIN_RETRY.min(left);
                    if !wait.is_zero() { std::thread::sleep(wait); }
                    break;
                }
                #[cfg(test)]
                node.rejoin_waits.fetch_add(1, Ordering::SeqCst);
                let _ = node.cv.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner());
            }
            continue;
        }
        let hello = match node.make_retry_hello() {
            Ok(h) => h,
            Err(e) => { node.give_up_rejoin(&e.message); return; }
        };
        match node.rejoin_request(&code, &hello) {
            Ok(ask) => {
                let still = {
                    let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
                    match &s.me { Me::Guest(g) => g.status == GuestStatus::Reconnecting, _ => false }
                };
                if !still { node.clear_rejoining(); return; }
                node.set_ask(&ask);
                let until = (Instant::now() + REJOIN_WAIT).min(deadline);
                if node.wait_rejoin(&ask, until) {
                    let status = {
                        let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
                        match &s.me { Me::Guest(g) => g.status, _ => GuestStatus::Ended }
                    };
                    if status != GuestStatus::Reconnecting { node.clear_rejoining(); return; }
                }
            }
            Err(e) => {
                if matches!(e.status, 400 | 401 | 403 | 404 | 409 | 413 | 429) {
                    node.give_up_rejoin(&e.message);
                    return;
                }
                std::thread::sleep(REJOIN_RETRY);
            }
        }
    }
}

async fn host_conn(node: Arc<Node>, conn: Connection) {
    let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(WITHIN, conn.accept_bi()).await else { return; };
    let Ok(Ok(Some(bytes))) = tokio::time::timeout(WITHIN, read_frame(&mut recv, HELLO_MOST)).await else { return; };
    let Ok(auth) = serde_json::from_slice::<Auth>(&bytes) else { let _ = conn.close(1u8.into(), b"refused"); return; };
    let (accepted, expired) = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return; };
        if h.ended { drop(s); let _ = conn.close(1u8.into(), b"ended"); return; }
        let expired = h.tick(node.now());
        h.admissions.retain(|_, a| a.at.elapsed() < KEEP_PENDING);
        let fresh = h.admissions.get(&auth.reply).is_some_and(|a| same(&a.guest_secret, &auth.guest) && a.hello_id == auth.id);
        let seat = if fresh {
            if let Some(a) = h.admissions.remove(&auth.reply) {
                h.pending.remove(&a.ask);
                let present = h.room.view().members.iter().any(|m| m.id == a.id && !m.host);
                Some((a.id, a.name, a.device, false, !present))
            } else { None }
        } else if let Some(token) = auth.resume.as_deref().filter(|t| !t.is_empty()) {
            let old = h.resumes.get(token).cloned();
            match old {
                Some(r) if r.seat != h.host_id => {
                    let member = h.room.view().members.into_iter().find(|m| m.id == r.seat && !m.host);
                    if let Some(m) = member {
                        h.resumes.remove(token);
                        Some((m.id, m.name, m.device, true, false))
                    } else if r.fresh {
                        // The host admitted this seat and sent its Ack, but no Hello registered it yet.
                        h.resumes.remove(token);
                        Some((r.seat, r.name, r.device, true, true))
                    } else { None }
                }
                _ => None,
            }
        } else { None };
        // Issue the next credential under the same lock that consumed the last one.
        let accepted = seat.map(|(id, name, device, resumed, fresh)| {
            let token = jasktv_engine::random_hex(24);
            h.resumes.insert(token.clone(), Resume { seat: id.clone(), name: name.clone(), device: device.clone(), fresh, active: false, at: Instant::now() });
            if h.resumes.len() > MOST_PENDING {
                if let Some(old) = h.resumes.iter().filter(|(_, r)| !r.active).min_by_key(|(_, r)| r.at).map(|(k, _)| k.clone()) { h.resumes.remove(&old); }
            }
            (id, name, device, resumed, token)
        });
        (accepted, expired)
    };
    deliver_host(&node, expired);
    let Some((id, name, device, _was_resume, resume_token)) = accepted else {
        let no = frame_bytes(&Ack { ok: false, seat: String::new(), resume: String::new() });
        let _ = write_last(&mut send, &no).await;
        let _ = conn.close(1u8.into(), b"refused");
        return;
    };
    #[cfg(test)]
    if _was_resume { node.resumed.fetch_add(1, Ordering::SeqCst); }
    let yes = frame_bytes(&Ack { ok: true, seat: id.clone(), resume: resume_token.clone() });
    if !matches!(tokio::time::timeout(WITHIN, write_frame(&mut send, &yes)).await, Ok(Ok(()))) {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Me::Host(h) = &mut s.me { h.resumes.remove(&resume_token); }
        drop(s);
        let _ = conn.close(1u8.into(), b"handshake");
        return;
    }
    let first = match tokio::time::timeout(HELLO_WAIT, read_frame(&mut recv, MOST)).await {
        Ok(Ok(Some(bytes))) => bytes,
        _ => {
            // Keep the resume token: the guest may have received the Ack just before its Hello was lost, and can come back with it.
            let _ = conn.close(1u8.into(), b"hello");
            return;
        }
    };
    let Ok(Up::Hello { .. }) = serde_json::from_slice::<Up>(&first) else {
        let no = frame_bytes(&Down::No { why: No::Bad });
        let _ = write_last(&mut send, &no).await;
        let _ = conn.close(1u8.into(), b"hello");
        return;
    };
    let out = Outbox::new();
    let taken = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return; };
        if h.ended { drop(s); let _ = conn.close(1u8.into(), b"ended"); return; }
        let now = node.now();
        let mut outs = h.tick(now);
        if !h.resumes.contains_key(&resume_token) {
            drop(s);
            deliver_host(&node, outs);
            let _ = conn.close(1u8.into(), b"refused");
            return;
        }
        outs.extend(h.room.take(&id, Up::Hello { name: name.clone(), device: device.clone() }, now));
        let refused = outs.iter().find_map(|(to, d)| match d {
            Down::No { why } if matches!(to, To::One(who) if who == &id) => Some(*why),
            _ => None,
        });
        if let Some(why) = refused {
            h.resumes.remove(&resume_token);
            Err(why)
        } else {
            h.resumes.retain(|k, r| r.seat != id || k == &resume_token);
            if let Some(r) = h.resumes.get_mut(&resume_token) { r.fresh = false; r.active = true; }
            h.next_token = h.next_token.wrapping_add(1);
            let token = h.next_token;
            let old = h.conns.insert(id.clone(), Link { out: out.clone(), token, conn: conn.clone() });
            node.bump_locked(&mut s);
            Ok((token, old, outs))
        }
    };
    let (token, old, outs) = match taken {
        Ok(taken) => taken,
        Err(why) => {
            let no = frame_bytes(&Down::No { why });
            let _ = write_last(&mut send, &no).await;
            let _ = conn.close(1u8.into(), b"refused");
            return;
        }
    };
    let writer = tokio::spawn(writer_loop(send, out.clone(), conn.clone(), b"gone"));
    if let Some(old) = old {
        old.out.drop_now();
        old.conn.close(1u8.into(), b"replaced");
    }
    deliver_host(&node, outs);
    let media_accept = {
        let node = node.clone();
        let guest = id.clone();
        let conn = conn.clone();
        tokio::spawn(async move {
            loop {
                match conn.accept_bi().await {
                    Ok((send, recv)) => {
                        let (node, guest) = (node.clone(), guest.clone());
                        tokio::spawn(async move { host_media(node, guest, send, recv).await; });
                    }
                    Err(_) => break,
                }
            }
        })
    };
    let mut recent: VecDeque<Instant> = VecDeque::new();
    loop {
        let Ok(Some(bytes)) = read_frame(&mut recv, MOST).await else { break; };
        let now = Instant::now();
        while recent.front().is_some_and(|t| now.saturating_duration_since(*t) >= IN_WINDOW) { recent.pop_front(); }
        if recent.len() >= IN_BURST { break; }
        recent.push_back(now);
        let Ok(mut up) = serde_json::from_slice::<Up>(&bytes) else { break; };
        let hello = matches!(&up, Up::Hello { .. });
        let bye = matches!(&up, Up::Bye);
        if hello { up = Up::Hello { name: name.clone(), device: device.clone() }; }
        if node.expire_if_due() { break; }
        let outs = {
            let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { break; };
            if h.ended || !h.conns.get(&id).is_some_and(|l| l.token == token) { break; }
            if bye { h.resumes.retain(|_, r| r.seat != id); }
            h.room.take(&id, up, node.now())
        };
        let refused = hello && outs.iter().any(|(to, d)| matches!(d, Down::No { .. }) && matches!(to, To::One(who) if who == &id));
        deliver_host(&node, outs);
        if refused || bye { break; }
    }
    let (outs, ended) = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return; };
        let ended = h.ended;
        let current = h.conns.get(&id).is_some_and(|l| l.token == token);
        // An ended room drained the map and queued End itself under the lock, so this connection only waits for it.
        if current && !ended {
            h.conns.remove(&id);
            if let Some(r) = h.resumes.get_mut(&resume_token) { r.active = false; r.at = Instant::now(); }
            h.share.left(&id);
            let outs = h.room.lost(&id, node.now());
            node.bump_locked(&mut s);
            (outs, ended)
        } else {
            (Vec::new(), ended)
        }
    };
    media_accept.abort();
    deliver_host(&node, outs);
    node.ensure_tick();
    if ended {
        let _ = tokio::time::timeout(LAST_WAIT, writer).await;
        let _ = conn.close(1u8.into(), b"ended");
    } else {
        out.drop_now();
        writer.abort();
        let _ = tokio::time::timeout(LAST_WAIT, writer).await;
        let _ = conn.close(1u8.into(), b"gone");
    }
}

/// Serves one guest's media stream on the connection the room already authenticated. Only a ticket, item, generation
/// and optional range are accepted; the bytes come from a file opened here or from the one shared live pull.
async fn host_media(node: Arc<Node>, guest: String, mut send: SendStream, mut recv: RecvStream) {
    let ask = match tokio::time::timeout(WITHIN, read_frame(&mut recv, HELLO_MOST)).await {
        Ok(Ok(Some(bytes))) => serde_json::from_slice::<MediaAsk>(&bytes).ok(),
        _ => None,
    };
    let Some(ask) = ask else { return; };
    let begun = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return; };
        if h.ended {
            Err((410, "The room has ended.".to_string()))
        } else if !h.room.view().members.iter().any(|m| m.id == guest && !m.host) {
            Err((403, "You aren't in this room.".to_string()))
        } else {
            let path = match h.share.source() {
                Some(super::share::Source::File(_)) => Some("video"),
                Some(super::share::Source::Live(_)) => Some("live"),
                None => None,
            };
            match path {
                None => Err((409, "The host isn't sending their stream.".to_string())),
                Some(path) => {
                    let source = h.share.source().cloned().unwrap_or(super::share::Source::Live(String::new()));
                    let taps = h.taps.clone();
                    match h.share.begin(&guest, &ask.ticket, &ask.item, path, ask.generation, Instant::now()) {
                        Ok((id, stop)) => Ok((id, stop, source, taps)),
                        Err(r) => Err((403, r.words().to_string())),
                    }
                }
            }
        }
    };
    let (stream_id, stop, source, taps) = match begun {
        Ok(v) => v,
        Err((status, why)) => { let _ = write_last(&mut send, &frame_bytes(&MediaHead::refused(status, &why))).await; return; }
    };
    let mut sent_bytes = 0u64;
    let mut transferred = Duration::ZERO;
    let mut live_sub: Option<(String, String)> = None;
    let head_result: Result<(MediaHead, Option<Box<dyn Read + Send>>), (u16, String)> = match source {
        super::share::Source::File(path) => {
            match super::share::open_file(&path, ask.range.map(|r| (r.from, r.to))) {
                Ok(super::share::FileRange::Whole { len, reader }) => {
                    #[cfg(test)]
                    let reader = test_failable_read(&node, &path, reader);
                    let head = MediaHead { status: 200, length: Some(len), from: 0, to: len.saturating_sub(1), content_type: super::share::content_type(&path).into(), error: None };
                    Ok((head, Some(reader)))
                }
                Ok(super::share::FileRange::Part { len, from, to, reader }) => {
                    #[cfg(test)]
                    let reader = test_failable_read(&node, &path, reader);
                    let head = MediaHead { status: 206, length: Some(len), from, to, content_type: super::share::content_type(&path).into(), error: None };
                    Ok((head, Some(reader)))
                }
                Ok(super::share::FileRange::Outside { len }) => Ok((MediaHead { status: 416, length: Some(len), content_type: super::share::content_type(&path).into(), ..MediaHead::default() }, None)),
                Err(_) => Err((404, "That file can't be read.".to_string())),
            }
        }
        super::share::Source::Live(channel) => {
            if ask.range.is_some() {
                Err((400, "Ranges aren't available for a live stream.".to_string()))
            } else {
                let sub = format!("{guest}#{stream_id}");
                let node_core = node.clone();
                let channel_key = channel.clone();
                let sub_key = sub.clone();
                let taps_live = taps.clone();
                let watched = tokio::task::spawn_blocking(move || live_watch(&node_core, &sub_key, &channel_key, &taps_live)).await;
                match watched {
                    Ok(Ok(rx)) => {
                        live_sub = Some((sub, channel));
                        Ok((MediaHead { status: 200, length: None, from: 0, to: 0, content_type: "video/mp2t".into(), error: None }, Some(Box::new(ChannelRead::from_live(rx)) as Box<dyn Read + Send>)))
                    }
                    Ok(Err(e)) => Err((502, format!("The channel couldn't be opened: {e}"))),
                    Err(_) => Err((502, "The channel couldn't be opened.".to_string())),
                }
            }
        }
    };
    let (head, reader) = match head_result {
        Ok(v) => v,
        Err((status, why)) => {
            let _ = write_last(&mut send, &frame_bytes(&MediaHead::refused(status, &why))).await;
            finish_host_stream(&node, &taps, &guest, stream_id, live_sub, sent_bytes, transferred);
            return;
        }
    };
    if write_frame(&mut send, &frame_bytes(&head)).await.is_err() {
        finish_host_stream(&node, &taps, &guest, stream_id, live_sub, sent_bytes, transferred);
        return;
    }
    let last = if let Some(reader) = reader {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<io::Result<Vec<u8>>>(4);
        let reader = std::sync::Mutex::new(reader);
        let expected = match (head.status, head.length) {
            (200, Some(len)) => Some(len),
            (206, Some(_)) => Some(head.to.saturating_sub(head.from).saturating_add(1)),
            _ => None,
        };
        let feeder = std::thread::Builder::new().name("room-media-read".into()).spawn(move || {
            let mut buf = vec![0u8; 64 << 10];
            let mut left = expected;
            loop {
                let limit = match left {
                    Some(0) => break,
                    Some(n) => (n.min(buf.len() as u64)) as usize,
                    None => buf.len(),
                };
                let got = { let mut r = reader.lock().unwrap_or_else(|e| e.into_inner()); r.read(&mut buf[..limit]) };
                match got {
                    Ok(0) => {
                        if left.is_some_and(|n| n > 0) {
                            let _ = tx.blocking_send(Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the file ended early")));
                        }
                        break;
                    }
                    Ok(n) => {
                        if let Some(l) = &mut left { *l = l.saturating_sub(n as u64); }
                        if tx.blocking_send(Ok(buf[..n].to_vec())).is_err() { break; }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => { let _ = tx.blocking_send(Err(e)); break; }
                }
            }
        });
        let feeder = match feeder {
            Ok(feeder) => feeder,
            Err(_) => {
                let _ = finish_stream(&mut send, LAST_WAIT).await;
                finish_host_stream(&node, &taps, &guest, stream_id, live_sub, sent_bytes, transferred);
                return;
            }
        };
        let ended = pump_host_media(&node, &stop, &mut send, &mut rx, &mut sent_bytes, &mut transferred, expected).await;
        drop(rx);
        // Waiting for the reader can block while a live source is silent; hand the join to a blocking task instead.
        let _ = tokio::task::spawn_blocking(move || { let _ = feeder.join(); });
        ended
    } else {
        Pumped::Done
    };
    match last {
        Pumped::Done | Pumped::Broken => { let _ = finish_stream(&mut send, LAST_WAIT).await; }
        Pumped::Stopped => { let _ = send.finish(); }
    }
    finish_host_stream(&node, &taps, &guest, stream_id, live_sub, sent_bytes, transferred);
}

#[cfg(test)]
fn test_failable_read(node: &Node, path: &Path, reader: Box<dyn Read + Send>) -> Box<dyn Read + Send> {
    let at = {
        let mut hook = node.fail_read.lock().unwrap_or_else(|e| e.into_inner());
        match hook.as_ref() {
            Some((p, at)) if p == path => { let at = *at; *hook = None; at }
            _ => return reader,
        }
    };
    Box::new(TestFailingRead { inner: reader, left: at })
}

#[cfg(test)]
struct TestFailingRead { inner: Box<dyn Read + Send>, left: u64 }

#[cfg(test)]
impl Read for TestFailingRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 { return Err(io::Error::new(io::ErrorKind::Other, "the test made the file unreadable")); }
        let most = (buf.len() as u64).min(self.left) as usize;
        let n = self.inner.read(&mut buf[..most])?;
        self.left = self.left.saturating_sub(n as u64);
        Ok(n)
    }
}

/// Watches one guest's part of a live pull: the channel is opened once under the provider gate and split by `Taps`.
fn live_watch(node: &Arc<Node>, sub: &str, channel: &str, taps: &super::share::Taps) -> io::Result<mpsc::Receiver<super::share::Outcome>> {
    #[cfg(test)]
    {
        let hook = node.live_source.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hook) = hook {
            return taps.watch(sub, channel, || Ok(Box::new(()) as Box<dyn Send>), move || hook());
        }
    }
    let _ = node;
    let core = node.core().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no host core"))?;
    let key = channel.to_string();
    if crate::api::live::configured_hls(&core, &key) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "HLS channels can't be sent to the room"));
    }
    let login = core.api.login_of_key(&core, &key).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no channel login"))?;
    let allowed = core.provider.streams_allowed(&login);
    let source = move || -> io::Result<super::share::Upstream> {
        let (url, agent) = core.api.upstream(&core, &key, false).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no channel address"))?;
        if hls_url(&url) {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "HLS channels can't be sent to the room"));
        }
        let http = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout_read(Duration::from_secs(15)).build();
        let mut req = http.get(&url);
        if !agent.is_empty() { req = req.set("User-Agent", &agent); }
        let reply = req.call().map_err(|_| io::Error::new(io::ErrorKind::Other, "the provider refused the channel"))?;
        if hls_type(reply.header("content-type").unwrap_or("")) {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "HLS channels can't be sent to the room"));
        }
        let mut reader = reply.into_reader();
        let mut head = Vec::with_capacity(7);
        while head.len() < 7 {
            let mut buf = [0u8; 7];
            match reader.read(&mut buf[..7 - head.len()]) {
                Ok(0) => break,
                Ok(n) => {
                    head.extend_from_slice(&buf[..n]);
                    if !b"#EXTM3U".starts_with(&head) { break; }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(io::Error::new(e.kind(), "the channel stopped sending")),
            }
        }
        if head.as_slice() == &b"#EXTM3U"[..] {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "HLS channels can't be sent to the room"));
        }
        let reader = io::Read::chain(io::Cursor::new(head), reader);
        Ok(super::share::Upstream::new(reader, super::share::Cancel::new(|| {})))
    };
    live_pull(taps, sub, channel, &login, allowed, source)
}

/// Whether a channel address itself names a playlist rather than a raw transport stream.
fn hls_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    path.ends_with(".m3u8") || path.ends_with(".m3u")
}

/// Whether a provider's content type names an HLS playlist.
fn hls_type(said: &str) -> bool {
    let said = said.to_ascii_lowercase();
    said.contains("mpegurl") || said.contains("m3u8")
}

/// Only the first guest takes a lease. Taps drops it after the reader, even on a failed start.
fn live_pull(taps: &super::share::Taps, sub: &str, channel: &str, login: &str, allowed: usize,
    source: impl FnOnce() -> io::Result<super::share::Upstream>) -> io::Result<mpsc::Receiver<super::share::Outcome>> {
    let stop = std::cell::OnceCell::new();
    taps.watch(sub, channel, || {
        let lease = crate::api::gate::GATE.room_stream(login, channel, allowed).ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "the login is in use"))?;
        stop.get_or_init(|| lease.stop.clone());
        Ok(Box::new(lease) as Box<dyn Send>)
    }, || {
        let stop = stop.get().unwrap().clone();
        if stop.stopped() { return Err(io::Error::new(io::ErrorKind::Interrupted, "the stream was stopped")); }
        let up = source()?;
        Ok(super::share::Upstream::new(RoomReader { reader: up.reader, stop }, up.cancel))
    })
}

struct RoomReader {
    reader: Box<dyn Read + Send>,
    stop: Arc<crate::api::gate::Stop>,
}

impl Read for RoomReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.stopped() { return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "the stream was stopped")); }
        self.reader.read(buf).map_err(|e| io::Error::new(e.kind(), "the channel stopped sending"))
    }
}

/// How a host media pump ended: cleanly at the expected end, stopped by the room, or broken by a read or write.
enum Pumped { Done, Stopped, Broken }

/// Copies bounded chunks to the guest, counting write time both ways for the upload figure; a pause only waits.
async fn pump_host_media(
    node: &Arc<Node>, stop: &super::share::Stop, send: &mut SendStream,
    rx: &mut tokio::sync::mpsc::Receiver<io::Result<Vec<u8>>>, sent: &mut u64, took: &mut Duration, expected: Option<u64>,
) -> Pumped {
    let mut window_bytes = 0u64;
    let mut window_took = Duration::ZERO;
    loop {
        let chunk = tokio::select! {
            _ = stop.stopped_async() => return Pumped::Stopped,
            got = rx.recv() => got,
        };
        let chunk = match chunk {
            Some(Ok(chunk)) => chunk,
            Some(Err(_)) => return if stop.stopped() { Pumped::Stopped } else { Pumped::Broken },
            None => {
                if stop.stopped() { return Pumped::Stopped; }
                return if expected.is_some_and(|n| *sent < n) { Pumped::Broken } else { Pumped::Done };
            }
        };
        if stop.stopped() { return Pumped::Stopped; }
        let at = Instant::now();
        let written = tokio::select! {
            _ = stop.stopped_async() => return Pumped::Stopped,
            r = send.write_all(&chunk) => r,
        };
        let elapsed = at.elapsed();
        *took = took.saturating_add(elapsed);
        if written.is_err() { return Pumped::Broken; }
        *sent = sent.saturating_add(chunk.len() as u64);
        window_bytes = window_bytes.saturating_add(chunk.len() as u64);
        window_took = window_took.saturating_add(elapsed);
        if window_bytes >= super::share::FEW && window_took >= super::share::LEAST {
            let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Me::Host(h) = &mut s.me { h.share.sent(window_bytes, window_took, Instant::now()); }
            window_bytes = 0;
            window_took = Duration::ZERO;
        }
        // Let the connection send and the room answer heartbeats while a fast guest keeps the channel full.
        tokio::task::yield_now().await;
    }
}

fn finish_host_stream(node: &Arc<Node>, taps: &super::share::Taps, guest: &str, id: u64, live: Option<(String, String)>, bytes: u64, took: Duration) {
    if let Some((sub, channel)) = live { taps.leave(&sub, &channel); }
    let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
    if let Me::Host(h) = &mut s.me {
        h.share.finish(guest, id);
        if bytes > 0 { h.share.sent(bytes, took, Instant::now()); }
    }
}

/// Reads live chunks from a blocking receiver for tiny_http on the guest's own local server.
struct ChannelRead {
    rx: tokio::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    rest: Vec<u8>,
    at: usize,
}

impl ChannelRead {
    fn from_live(rx: mpsc::Receiver<super::share::Outcome>) -> Self {
        let (tx, out) = tokio::sync::mpsc::channel::<io::Result<Vec<u8>>>(4);
        std::thread::Builder::new().name("room-live-read".into()).spawn(move || {
            for got in rx {
                let item = match got {
                    Ok(chunk) if chunk.is_empty() => {
                        let _ = tx.blocking_send(Ok(Vec::new()));
                        break;
                    }
                    Ok(chunk) => Ok(chunk.to_vec()),
                    Err(e) => Err(e),
                };
                if tx.blocking_send(item).is_err() { break; }
            }
        }).ok();
        ChannelRead { rx: out, rest: Vec::new(), at: 0 }
    }

    fn new(rx: tokio::sync::mpsc::Receiver<io::Result<Vec<u8>>>) -> Self {
        ChannelRead { rx, rest: Vec::new(), at: 0 }
    }
}

impl Read for ChannelRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() { return Ok(0); }
        while self.at >= self.rest.len() {
            match self.rx.blocking_recv() {
                None => return Ok(0),
                Some(Ok(chunk)) if chunk.is_empty() => return Ok(0),
                Some(Ok(chunk)) => { self.rest = chunk; self.at = 0; }
                Some(Err(e)) => return Err(e),
            }
        }
        let n = (self.rest.len() - self.at).min(buf.len());
        buf[..n].copy_from_slice(&self.rest[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Opens a guest's stream on the room's own connection and returns the host's head and the byte stream.
async fn open_guest_media(conn: Connection, ask: &MediaAsk) -> Result<(MediaHead, RecvStream), String> {
    let (mut send, mut recv) = tokio::time::timeout(WITHIN, conn.open_bi()).await.map_err(|_| "the host didn't answer".to_string())?.map_err(|e| e.to_string())?;
    let bytes = frame_bytes(ask);
    if bytes.is_empty() { return Err("the ask is too large".into()); }
    tokio::time::timeout(WITHIN, write_frame(&mut send, &bytes)).await.map_err(|_| "the host didn't answer".to_string())?.map_err(|e| e.to_string())?;
    let raw = match tokio::time::timeout(WITHIN, read_frame(&mut recv, HELLO_MOST)).await {
        Ok(Ok(Some(bytes))) => bytes,
        Ok(Ok(None)) | Ok(Err(_)) => return Err("the host closed the stream".into()),
        Err(_) => return Err("the host didn't answer".into()),
    };
    let head: MediaHead = serde_json::from_slice(&raw).map_err(|_| "the host's answer was unreadable".to_string())?;
    Ok((head, recv))
}

/// The host's word for what it sends, kept only if it is a plain media type: it comes from somebody else's device.
fn media_type(said: &str) -> &str {
    let plain = said.len() <= 60 && said.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-.+".contains(&b));
    let known = said.starts_with("video/") || said.starts_with("audio/") || said == "application/vnd.apple.mpegurl" || said == "application/x-mpegurl";
    if plain && known { said } else { "application/octet-stream" }
}

/// The address and the ask must still belong to the same grant when the player opens it.
fn guest_ask_now(node: &Node, query: &str, range: Option<MediaRange>) -> Result<(Connection, MediaAsk), (String, u16)> {
    let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
    let Me::Guest(g) = &s.me else { return Err(("Only a guest streams the host's room media.".into(), 403)); };
    let (GuestStatus::Joined, Some(conn)) = (&g.status, g.conn.clone()) else {
        return Err(("Not connected to the room yet.".to_string(), 503));
    };
    let Some(v) = g.view.as_ref() else { return Err(("No room view.".to_string(), 503)); };
    let Some(media) = v.playback.media.as_ref() else { return Err(("Nothing is playing.".to_string(), 404)); };
    let ticket = v.sharing.ticket.clone().filter(|_| v.sharing.on);
    let item = v.sharing.item.clone().filter(|_| v.sharing.on);
    let (Some(ticket), Some(item)) = (ticket, item) else { return Err(("The host isn't sending their stream.".to_string(), 404)); };
    if media.identity() != item { return Err(("That title has changed.".to_string(), 409)); }
    let mut ask = MediaAsk { ticket, item, generation: v.sharing.generation, range: None };
    if !same(query, &ask.query()) { return Err(("That stream has changed.".to_string(), 409)); }
    ask.range = range;
    Ok((conn, ask))
}

/// A reconnect may replace the connection, never the grant behind an HTTP response.
fn guest_connection(node: &Node, ask: &MediaAsk) -> Option<Connection> {
    let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
    let Me::Guest(g) = &s.me else { return None; };
    let v = g.view.as_ref()?;
    let share = &v.sharing;
    if g.status != GuestStatus::Joined || !share.on || share.generation != ask.generation || share.item.as_deref() != Some(ask.item.as_str())
        || share.ticket.as_deref() != Some(ask.ticket.as_str()) || v.playback.media.as_ref()?.identity() != ask.item.as_str() {
        return None;
    }
    g.conn.clone()
}

/// Feeds one guest HTTP response body from the host's stream, asking again from the byte it had a few times after a break.
async fn feed_guest_media(node: Arc<Node>, mut ask: MediaAsk, head: MediaHead, mut recv: RecvStream, tx: tokio::sync::mpsc::Sender<io::Result<Vec<u8>>>) {
    let retry = (head.status == 200 || head.status == 206) && head.length.is_some();
    let (start, end) = (head.from, head.to);
    let expected = match (head.status, head.length) {
        (200, Some(len)) => len,
        (206, Some(_)) => head.to.saturating_sub(head.from).saturating_add(1),
        _ => 0,
    };
    let mut sent = 0u64;
    let mut tries = 0usize;
    let mut buf = vec![0u8; 64 << 10];
    let fail = loop {
        let want = if retry { usize::try_from(expected.saturating_sub(sent)).unwrap_or(usize::MAX).min(buf.len()) } else { buf.len() };
        if retry && want == 0 { break None; }
        let got = recv.read(&mut buf[..want]).await;
        let Some(conn) = guest_connection(&node, &ask) else { break Some(io::Error::new(io::ErrorKind::Other, "the room stream changed")); };
        match got {
            Ok(Some(n)) => {
                sent = sent.saturating_add(n as u64);
                if tx.send(Ok(buf[..n].to_vec())).await.is_err() { return; }
                continue;
            }
            Ok(None | Some(0)) => {
                if !retry || sent >= expected { break None; }
                if tries >= MEDIA_RETRIES { break Some(io::Error::new(io::ErrorKind::UnexpectedEof, "the host's stream ended early")); }
            }
            Err(_) => {
                if !retry || tries >= MEDIA_RETRIES { break Some(io::Error::new(io::ErrorKind::Other, "the host's stream broke")); }
            }
        }
        tries += 1;
        let from = start.saturating_add(sent);
        ask.range = Some(MediaRange { from, to: Some(end) });
        match open_guest_media(conn, &ask).await {
            Ok((rhead, rrecv)) if rhead.length == head.length && rhead.answers(ask.range) => recv = rrecv,
            Ok(_) => break Some(io::Error::new(io::ErrorKind::Other, "the host refused the resumed range")),
            Err(_) if tries >= MEDIA_RETRIES => break Some(io::Error::new(io::ErrorKind::Other, "the host could not resume the stream")),
            Err(_) => {}
        }
    };
    if let Some(e) = fail { let _ = tx.send(Err(e)).await; }
}

/// A guest's local HTTP address for the host's stream: `/s/<secret>/api/room/media`, answered only while in the room.
pub(crate) fn serve_guest_media(core: &Core, request: tiny_http::Request, prefix: &str) {
    let _ = core;
    let Some(node) = current_node() else { let _ = request.respond(tiny_http::Response::from_string("no room").with_status_code(404)); return; };
    let range = range_header(request.headers().iter().find(|h| h.field.equiv("Range")).map(|h| h.value.as_str()));
    let _ = prefix;
    let query = request.url().split_once('?').map_or("", |(_, q)| q);
    let (conn, ask) = match guest_ask_now(&node, query, range) {
        Ok(v) => v,
        Err((why, status)) => { let _ = request.respond(tiny_http::Response::from_string(why).with_status_code(status)); return; }
    };
    crate::library::on_its_own(request, move |request| {
        let ask_owned = ask.clone();
        let opened = node.net.run(async move { open_guest_media(conn, &ask_owned).await });
        let (head, recv) = match opened {
            Ok(v) => v,
            Err(e) => { let _ = request.respond(tiny_http::Response::from_string(e).with_status_code(502)); return; }
        };
        if head.status != 200 && head.status != 206 {
            let code = head.status.clamp(400, 599);
            let _ = request.respond(tiny_http::Response::from_string(head.error.unwrap_or_else(|| "can't open that".into())).with_status_code(code));
            return;
        }
        if !head.answers(ask.range) || guest_connection(&node, &ask).is_none() {
            let _ = request.respond(tiny_http::Response::from_string("the room stream changed").with_status_code(409));
            return;
        }
        let (tx, rx) = tokio::sync::mpsc::channel::<io::Result<Vec<u8>>>(4);
        let feed_node = node.clone();
        let feed_head = head.clone();
        let feed_ask = ask.clone();
        node.net.handle.spawn(async move { feed_guest_media(feed_node, feed_ask, feed_head, recv, tx).await; });
        let mut headers = vec![tiny_http::Header::from_bytes(&b"Content-Type"[..], media_type(&head.content_type).as_bytes()).unwrap()];
        let body_len = match head.status {
            206 => {
                let range = content_range(&head).into_bytes();
                headers.push(tiny_http::Header::from_bytes(&b"Content-Range"[..], range).unwrap());
                Some(head.to.saturating_sub(head.from).saturating_add(1))
            }
            _ => match head.length {
                Some(len) if head.from == 0 && head.to == len.saturating_sub(1) => Some(len),
                Some(_) => Some(head.to.saturating_sub(head.from).saturating_add(1)),
                None => None,
            },
        };
        if head.length.is_some() {
            headers.push(tiny_http::Header::from_bytes(&b"Accept-Ranges"[..], &b"bytes"[..]).unwrap());
        }
        let response = tiny_http::Response::new(
            tiny_http::StatusCode(head.status),
            headers,
            ChannelRead::new(rx),
            body_len.and_then(|n| usize::try_from(n).ok()),
            None,
        );
        let _ = request.respond(response);
    });
}

/// Queues the last End on each drained connection and finishes its writer, so nothing can follow it. True if any.
fn end_host_links(links: Vec<Link>) -> bool {
    let bytes = frame_bytes(&Down::End);
    let any = !links.is_empty();
    for l in links {
        if !l.out.push(down_kind(&Down::End), bytes.clone()) {
            l.out.drop_now();
            let _ = l.conn.close(1u8.into(), b"slow");
        }
        l.out.finish();
    }
    any
}

fn deliver_host(node: &Node, outs: Vec<(To, Down)>) {
    if outs.is_empty() { return; }
    let visible = outs.iter().any(|(_, d)| !matches!(d, Down::Pong { .. }));
    for (to, down) in outs {
        let kind = down_kind(&down);
        let bytes = frame_bytes(&down);
        if bytes.is_empty() { continue; }
        let targets = {
            let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { return; };
            match &down {
                Down::Chat { from, name, text, at } => {
                    if h.chat.len() >= CHAT_KEEP { h.chat.remove(0); }
                    h.chat.push(json!({ "from": from, "name": name, "text": text, "at": at }));
                }
                Down::React { from, name, what } => {
                    h.reaction = Some(json!({ "from": from, "name": name, "what": what, "at": clock() }));
                }
                _ => {}
            }
            let mut targets = Vec::new();
            for (id, link) in &h.conns {
                let go = match &to { To::All => true, To::But(x) => x != id, To::One(x) => x == id };
                if go { targets.push((link.out.clone(), link.conn.clone())); }
            }
            targets
        };
        for (out, conn) in targets {
            if !out.push(kind, bytes.clone()) {
                out.drop_now();
                let _ = conn.close(1u8.into(), b"slow");
            }
        }
    }
    if visible {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        node.bump_locked(&mut s);
    }
}

/// A failure for the local app: a status and a short plain reason, never an address or secret.
#[derive(Debug)]
pub(super) struct Fail {
    status: u16,
    message: String,
}

impl Fail {
    fn bad(m: impl Into<String>) -> Fail { Fail { status: 400, message: m.into() } }
    fn unauth() -> Fail { Fail { status: 401, message: "Sign in to use watch together.".into() } }
    fn forbidden(m: impl Into<String>) -> Fail { Fail { status: 403, message: m.into() } }
    fn not_found(m: impl Into<String>) -> Fail { Fail { status: 404, message: m.into() } }
    fn conflict(m: impl Into<String>) -> Fail { Fail { status: 409, message: m.into() } }
    fn unavailable(m: impl Into<String>) -> Fail { Fail { status: 501, message: m.into() } }
    fn server(m: impl Into<String>) -> Fail { Fail { status: 502, message: m.into() } }
}

fn fail_json(e: Fail) -> (u16, Value) {
    (e.status, json!({ "error": e.message }))
}

fn ok_json(v: Value) -> (u16, Value) { (200, v) }

fn body_json(body: Option<&[u8]>) -> Result<Value, Fail> {
    let b = body.ok_or_else(|| Fail::bad("Expected a JSON body."))?;
    let v: Value = serde_json::from_slice(b).map_err(|_| Fail::bad("Expected JSON."))?;
    if !v.is_object() { return Err(Fail::bad("Expected a JSON object.")); }
    Ok(v)
}

fn account(core: &Core, method: &str, path: &str, body: Option<Value>) -> Result<Value, Fail> {
    account_within(core, method, path, body, Duration::from_secs(15))
}

/// One account-server call whose connect and whole response fit inside `within`, for a caller that has promised to
/// finish by then (a room leave while the app quits).
fn account_within(core: &Core, method: &str, path: &str, body: Option<Value>, within: Duration) -> Result<Value, Fail> {
    let (client, token, _, _) = core.link.file_access().ok_or_else(Fail::unauth)?;
    let url = format!("{}{path}", client.base());
    account_call(method, &url, &token, body, within)
}

/// One account-server call whose connect and whole response fit inside `within`.
fn account_call(method: &str, url: &str, token: &str, body: Option<Value>, within: Duration) -> Result<Value, Fail> {
    let within = within.max(Duration::from_millis(1));
    let agent = ureq::AgentBuilder::new().timeout_connect(within.min(Duration::from_secs(5))).timeout(within).build();
    let req = agent.request(method, url).set("Authorization", &format!("Bearer {token}"));
    let res = match body {
        Some(b) => req.set("Content-Type", "application/json").send_json(b),
        None => req.call(),
    };
    match res {
        Ok(resp) => resp.into_json::<Value>().map_err(|_| Fail::server("The account server gave an unreadable answer.")),
        Err(ureq::Error::Status(status, resp)) => {
            let body: Value = resp.into_json().unwrap_or_default();
            let message = body["message"].as_str().or_else(|| body["error"].as_str()).unwrap_or("The account server refused.").to_string();
            let status = match status {
                400 | 401 | 403 | 404 | 409 | 413 | 429 => status,
                _ => 502,
            };
            Err(Fail { status, message })
        }
        Err(_) => Err(Fail::server("Can't reach the account server.")),
    }
}

fn relay_mode() -> Result<RelayMode, Fail> {
    match std::env::var("JASKTV_RELAY").ok().filter(|u| !u.is_empty()) {
        Some(u) => {
            let url = u.parse::<iroh::RelayUrl>().map_err(|_| Fail::server("The relay address is not valid."))?;
            Ok(RelayMode::Custom(iroh::RelayMap::from_iter([url])))
        }
        None => Ok(RelayMode::Default),
    }
}

static SESSION: Mutex<Option<Arc<Node>>> = Mutex::new(None);
/// Serialises opening, joining, answering, leaving and ending, so two first uses can't both start a room.
static CHANGING: Mutex<()> = Mutex::new(());

fn off_snapshot() -> Value { json!({ "open": false, "state": "off", "rev": 0 }) }

fn clear_session(node: &Arc<Node>) {
    let gone = {
        let mut g = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_some_and(|n| Arc::ptr_eq(n, node)) { g.take() } else { None }
    };
    if let Some(gone) = gone { gone.abandon(); }
}

fn replace_session(node: Arc<Node>) {
    let old = { SESSION.lock().unwrap_or_else(|e| e.into_inner()).replace(node) };
    if let Some(old) = old { old.abandon(); }
}

/// What the relay follows of the room it is sending for: what plays, whether it runs, where it is (ms, projected to now),
/// which playback generation, and whether the room has ended. None: this device hosts no room.
pub(super) fn relay_view() -> Option<(Media, bool, i64, u64, bool)> {
    let node = current_node()?;
    let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
    let Me::Host(h) = &s.me else { return None };
    let pb = h.room.view().playback;
    let at = if pb.playing { pb.at_ms.saturating_add(crate::link::now_ms().saturating_sub(pb.host_ms)) } else { pb.at_ms };
    Some((pb.media?, pb.playing, at, h.room.media_generation(), h.ended))
}

fn current_node() -> Option<Arc<Node>> { SESSION.lock().unwrap_or_else(|e| e.into_inner()).clone() }

/// The local API's routes under `/api/room`: `parts` is what follows `room`.
pub(crate) fn handle(core: &Core, parts: &[&str], query: &HashMap<String, String>, body: Option<&[u8]>) -> (u16, Value) {
    let result = match parts {
        [] => get_room(query),
        ["open"] => open_route(core, body),
        ["join"] => join_route(core, body),
        ["answer"] => answer_route(core, body),
        ["leave"] => leave_route(core, query),
        ["end"] => end_route(core),
        ["play"] => {
            let v = body_json(body);
            v.and_then(|v| {
                let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
                node.play(&v)?;
                Ok(node.snapshot())
            })
        }
        ["jump"] => {
            let v = body_json(body);
            v.and_then(|v| {
                let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
                node.jump(&v)?;
                Ok(node.snapshot())
            })
        }
        ["chat"] => {
            let v = body_json(body);
            v.and_then(|v| {
                let text = v["text"].as_str().ok_or_else(|| Fail::bad("Expected {text}."))?;
                let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
                node.chat(text)?;
                Ok(node.snapshot())
            })
        }
        ["react"] => {
            let v = body_json(body);
            v.and_then(|v| {
                let what = v["what"].as_str().ok_or_else(|| Fail::bad("Expected {what}."))?;
                let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
                node.react(what)?;
                Ok(node.snapshot())
            })
        }
        ["host-only"] => {
            let v = body_json(body);
            v.and_then(|v| {
                let on = v["on"].as_bool().ok_or_else(|| Fail::bad("Expected {on}."))?;
                let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
                node.set_host_only(on)?;
                Ok(node.snapshot())
            })
        }
        ["share"] => {
            let v = body_json(body);
            v.and_then(|v| {
                let on = v["on"].as_bool().ok_or_else(|| Fail::bad("Expected {on}."))?;
                let up_bps = v["upBps"].as_u64().or_else(|| v["up_bps"].as_u64()).unwrap_or(0);
                let fits = v["fits"].as_bool().unwrap_or(false);
                let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
                node.set_sharing(on, up_bps, fits)?;
                Ok(node.snapshot())
            })
        }
        ["relay"] => return super::relay::route(core, body),
        ["cleanup"] => cleanup_route(core),
        ["waiting"] => {
            let v = body_json(body);
            v.and_then(|v| {
                let on = v["on"].as_bool().ok_or_else(|| Fail::bad("Expected {on}."))?;
                let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
                node.set_waiting(on)?;
                Ok(node.snapshot())
            })
        }
        _ => Err(Fail::not_found("No such room action.")),
    };
    result.map_or_else(fail_json, ok_json)
}

fn get_room(query: &HashMap<String, String>) -> Result<Value, Fail> {
    let Some(since) = query.get("since").and_then(|s| s.parse::<u64>().ok()) else {
        return Ok(current_node().map_or_else(off_snapshot, |n| n.snapshot()));
    };
    let deadline = Instant::now() + WAIT;
    loop {
        let Some(node) = current_node() else { return Ok(off_snapshot()); };
        let snap = node.snapshot();
        if snap["rev"].as_u64() != Some(since) || Instant::now() >= deadline { return Ok(snap); }
        if let Some(v) = node.snapshot_for_wait(since, deadline) {
            if let Some(cur) = current_node() {
                if Arc::ptr_eq(&cur, &node) { return Ok(v); }
            } else { return Ok(off_snapshot()); }
        }
    }
}

fn ask_from(v: &Value) -> Result<String, Fail> {
    v["ask"].as_str().filter(|a| !a.is_empty() && a.len() <= 256).map(str::to_string)
        .ok_or_else(|| Fail::server("The account server gave no room request."))
}

fn account_join(core: &Core, code: &str, hello: &str) -> Result<String, Fail> {
    let joined = account(core, "POST", "/v1/rooms/join", Some(json!({ "code": code, "hello": hello })))?;
    ask_from(&joined)
}

/// Codes of host rooms whose server delete still has to happen, kept on disk so a failed or killed cleanup is retried.
static CLEANUP_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn cleanup_path() -> PathBuf {
    #[cfg(test)]
    if let Some(path) = TEST_CLEANUP_PATH.with(|p| p.borrow().clone()) { return path; }
    #[cfg(test)]
    {
        static TEST_PATH: OnceLock<PathBuf> = OnceLock::new();
        return TEST_PATH.get_or_init(|| std::env::temp_dir().join(format!("jasktv-room-cleanup-{}.json", std::process::id()))).clone();
    }
    #[cfg(not(test))]
    crate::base_dir().join("room-cleanup.json")
}

#[cfg(test)]
thread_local! {
    static TEST_CLEANUP_PATH: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Points this test thread's room cleanup path at a file of its own, restoring the old one afterwards.
#[cfg(test)]
pub(crate) fn with_cleanup_path_for_test<T>(path: &Path, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) { TEST_CLEANUP_PATH.with(|p| *p.borrow_mut() = self.0.take()); }
    }
    let old = TEST_CLEANUP_PATH.with(|p| p.replace(Some(path.to_path_buf())));
    let _restore = Restore(old);
    f()
}

/// Seeds a host room for a route test and returns nothing; only tests use it.
#[cfg(test)]
pub(crate) fn install_host_for_test(code: &str) {
    let net = Net::start(RelayMode::Disabled, false).unwrap();
    replace_session(Node::host(net, "host", "Host", "pc", code, 0));
}

fn valid_room_code(s: &str) -> bool { !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()) }

fn load_pending(path: &Path) -> Vec<String> {
    let mut v: Vec<String> = crate::link::read_kept(path).unwrap_or_default();
    v.retain(|c| valid_room_code(c));
    v.sort();
    v.dedup();
    v.truncate(MOST_PENDING);
    v
}

fn store_pending(path: &Path, codes: &[String]) {
    if codes.is_empty() { let _ = std::fs::remove_file(path); return; }
    if let Ok(text) = serde_json::to_string(codes) { let _ = crate::link::write_kept(path, &text); }
}

fn remember_pending(path: &Path, code: &str) {
    if !valid_room_code(code) { return; }
    let _g = CLEANUP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut codes = load_pending(path);
    if !codes.iter().any(|c| c == code) {
        codes.push(code.to_string());
        if codes.len() > MOST_PENDING { codes.remove(0); }
        store_pending(path, &codes);
    }
}

fn forget_pending(path: &Path, code: &str) {
    let _g = CLEANUP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut codes = load_pending(path);
    let before = codes.len();
    codes.retain(|c| c != code);
    if codes.len() != before { store_pending(path, &codes); }
}

fn active_host_code() -> Option<String> {
    let node = current_node()?;
    let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
    match &s.me { Me::Host(h) if !h.ended => Some(h.code.clone()), _ => None }
}

/// Retries every persisted cleanup except the room this device currently hosts. Returns how many are still pending.
fn flush_pending_with<F>(path: &Path, mut delete: F) -> usize
where
    F: FnMut(&str) -> Result<(), Fail>,
{
    let active = active_host_code();
    let codes = load_pending(path);
    let mut left = 0;
    for code in codes {
        if active.as_deref() == Some(code.as_str()) { continue; }
        match delete(&code) {
            Ok(()) => forget_pending(path, &code),
            Err(e) if e.status == 404 || e.status == 403 => forget_pending(path, &code),
            Err(_) => left += 1,
        }
    }
    left
}

fn cleanup_now(core: &Core) -> usize {
    let path = cleanup_path();
    if load_pending(&path).is_empty() { return 0; }
    flush_pending_with(&path, |code| account(core, "DELETE", "/v1/rooms", Some(json!({ "code": code }))).map(|_| ()))
}

fn delete_room_with(core: &Core, path: &Path, code: &str) -> Result<(), Fail> {
    delete_room_within(core, path, code, Duration::from_secs(15))
}

/// Deletes a room code with an answer that fits inside `within`; the request runs on its own thread so a slow
/// connect, lookup or answer cannot hold the caller past its wait. A late answer is ignored and the code stays
/// pending for the next retry.
fn delete_room_within(core: &Core, path: &Path, code: &str, within: Duration) -> Result<(), Fail> {
    let started = Instant::now();
    remember_pending(path, code);
    let (client, token, _, _) = core.link.file_access().ok_or_else(Fail::unauth)?;
    let left = within.saturating_sub(started.elapsed());
    if left.is_zero() {
        return Err(Fail::server("The room delete stayed pending; the wait ran out."));
    }
    let url = format!("{}/v1/rooms", client.base());
    let body = json!({ "code": code });
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("core-room-delete".into()).spawn(move || {
        let _ = tx.send(account_call("DELETE", &url, &token, Some(body), left));
    });
    if spawned.is_err() {
        return Err(Fail::server("Couldn't start the room cleanup."));
    }
    let result = match rx.recv_timeout(left) {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(Fail::server("The account server didn't answer in time.")),
    };
    match &result {
        Ok(()) => forget_pending(path, code),
        Err(e) if e.status == 404 || e.status == 403 => forget_pending(path, code),
        Err(_) => {}
    }
    result
}

/// Retries the host-room cleanups left at `path` with `core` itself, not the process-wide core. Returns how many remain.
fn retry_pending(core: &Core, path: &Path) -> usize {
    if load_pending(path).is_empty() { return 0; }
    flush_pending_with(path, |code| account(core, "DELETE", "/v1/rooms", Some(json!({ "code": code }))).map(|_| ()))
}

fn cleanup_route(core: &Core) -> Result<Value, Fail> {
    core.link.file_access().ok_or_else(Fail::unauth)?;
    let left = cleanup_now(core);
    Ok(json!({ "ok": left == 0, "pending": left }))
}

fn open_route(core: &Core, body: Option<&[u8]>) -> Result<Value, Fail> {
    let _guard = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    if current_node().is_some_and(|n| n.active()) { return Err(Fail::conflict("A room is already open.")); }
    let v = match body {
        Some(b) if !b.is_empty() => {
            let v: Value = serde_json::from_slice(b).map_err(|_| Fail::bad("Expected JSON."))?;
            if !v.is_object() { return Err(Fail::bad("Expected a JSON object.")); }
            v
        }
        _ => json!({}),
    };
    core.link.file_access().ok_or_else(Fail::unauth)?;
    let device = core.link.device_kind().to_string();
    let name = {
        let asked = clean(v["name"].as_str().unwrap_or(""), 60);
        if asked.is_empty() { let n = clean(&core.link.name(), 60); if n.is_empty() { "Someone".into() } else { n } } else { asked }
    };
    cleanup_now(core);
    let relay = relay_mode()?;
    let net = Net::start(relay, true).map_err(|_| Fail::server("Couldn't start the room connection."))?;
    let mut created = account(core, "POST", "/v1/rooms", None);
    if matches!(&created, Err(e) if e.status == 409) {
        cleanup_now(core);
        created = account(core, "POST", "/v1/rooms", None);
    }
    let created = match created {
        Ok(v) => v,
        Err(e) => { net.stop_join(); return Err(e); }
    };
    let code = created["code"].as_str().filter(|c| !c.is_empty() && c.len() <= 16).map(str::to_string);
    let expires_at = created["expiresAt"].as_i64().unwrap_or(0);
    let Some(code) = code else {
        net.stop_join();
        return Err(Fail::server("The account server gave no room code."));
    };
    remember_pending(&cleanup_path(), &code);
    let host_id = format!("h-{}", jasktv_engine::random_hex(8));
    let node = Node::host(net, &host_id, &name, &device, &code, expires_at);
    replace_session(node.clone());
    Ok(node.snapshot())
}

fn join_route(core: &Core, body: Option<&[u8]>) -> Result<Value, Fail> {
    let _guard = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    if current_node().is_some_and(|n| n.active()) { return Err(Fail::conflict("A room is already open.")); }
    let v = body_json(body)?;
    let code = v["code"].as_str().map(|c| c.trim().to_ascii_uppercase()).filter(|c| !c.is_empty() && c.len() <= 16).ok_or_else(|| Fail::bad("Expected {code}."))?;
    core.link.file_access().ok_or_else(Fail::unauth)?;
    let device = core.link.device_kind().to_string();
    let name = {
        let n = clean(&core.link.name(), 60);
        if n.is_empty() { "Someone".into() } else { n }
    };
    let relay = relay_mode()?;
    let net = Net::start(relay, true).map_err(|_| Fail::server("Couldn't start the room connection."))?;
    let local_id = format!("m-{}", jasktv_engine::random_hex(8));
    let node = Node::guest(net.clone(), &local_id, &name, &device, &code);
    let hello = match node.make_hello() { Ok(h) => h, Err(e) => { net.stop_join(); return Err(e); } };
    replace_session(node.clone());
    let ask = match account_join(core, &code, &hello) {
        Ok(a) => a,
        Err(e) => { clear_session(&node); net.stop_join(); return Err(e); }
    };
    node.set_ask(&ask);
    arm_wait_deadline(&node, &ask, WAIT_HOST);
    Ok(node.snapshot())
}

/// Closes a guest's initial wait when the host never answers, leaving a retryable failure rather than waiting forever.
fn arm_wait_deadline(node: &Arc<Node>, ask: &str, within: Duration) {
    let waiting = node.clone();
    let wait_ask = ask.to_string();
    node.net.handle.spawn(async move {
        tokio::time::sleep(within).await;
        let expired = {
            let mut s = waiting.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Me::Guest(g) = &mut s.me {
                if g.status == GuestStatus::Waiting && g.pending_ask.as_deref() == Some(wait_ask.as_str()) {
                    g.status = GuestStatus::Failed;
                    g.error = Some("The host didn't answer. Try again.".into());
                    g.clear_room();
                    waiting.bump_locked(&mut s);
                    true
                } else { false }
            } else { false }
        };
        if expired { waiting.net.signal_close(); }
    });
}

fn check_answer_reply(got: &Value) -> Result<(), Fail> {
    if got["delivered"].as_bool() == Some(false) {
        return Err(Fail::server("The guest didn't receive the answer. Ask them to try again."));
    }
    Ok(())
}

fn answer_route(core: &Core, body: Option<&[u8]>) -> Result<Value, Fail> {
    let _guard = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let v = body_json(body)?;
    let ask = v["ask"].as_str().filter(|a| !a.is_empty() && a.len() <= 256).ok_or_else(|| Fail::bad("Expected {ask}."))?;
    let allow = v["allow"].as_bool().unwrap_or(false);
    let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
    if !node.is_host() { return Err(Fail::forbidden("Only the host answers a knock.")); }
    core.link.file_access().ok_or_else(Fail::unauth)?;
    answer_knock_with(&node, ask, allow, |ask, reply| {
        account(core, "POST", "/v1/rooms/answer", Some(json!({ "ask": ask, "reply": reply })))
    })
}

/// Answers a knock: the admission is made valid before the reply is passed on, and taken out again if that fails.
fn answer_knock_with<F>(node: &Arc<Node>, ask: &str, allow: bool, push: F) -> Result<Value, Fail>
where
    F: FnOnce(&str, Option<&str>) -> Result<Value, Fail>,
{
    let plan = node.plan_answer(ask, allow)?;
    node.reserve_answer(&plan)?;
    let reply = plan.reply.clone();
    let got = match push(&plan.ask, reply.as_deref()) {
        Ok(got) => got,
        Err(e) => {
            node.unreserve_answer(&plan);
            if e.status == 404 { node.finish_answer(plan); }
            return Err(e);
        }
    };
    if let Err(e) = check_answer_reply(&got) {
        node.unreserve_answer(&plan);
        return Err(e);
    }
    // A yes stays pending until the guest's authenticated connection acknowledges it (or its deadline passes).
    if plan.admission.is_none() { node.finish_answer(plan); }
    Ok(node.snapshot())
}

fn end_route(core: &Core) -> Result<Value, Fail> {
    let _guard = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
    if !node.is_host() { return Err(Fail::forbidden("Only the host can end the room.")); }
    let code = { let s = node.shared.lock().unwrap_or_else(|e| e.into_inner()); match &s.me { Me::Host(h) => h.code.clone(), _ => String::new() } };
    node.end_room()?;
    clear_session(&node);
    let _ = delete_room_with(core, &cleanup_path(), &code);
    Ok(json!({ "ok": true }))
}

/// How long a leave may wait for the room lock and the account server unless the caller asks for another time.
const LEAVE_WAIT_DEFAULT: Duration = Duration::from_secs(30);
/// The longest a caller may ask leave to wait, so a bad query cannot hold an HTTP worker indefinitely.
const LEAVE_WAIT_MOST: Duration = Duration::from_secs(60);

fn leave_wait(query: &HashMap<String, String>) -> Duration {
    query.get("wait_ms").and_then(|s| s.parse::<u64>().ok())
        .map(|ms| Duration::from_millis(ms).min(LEAVE_WAIT_MOST))
        .unwrap_or(LEAVE_WAIT_DEFAULT)
}

/// Takes the room lock, or gives up once `within` has passed, so a leave on the way out is bounded even if another
/// room route is waiting on the account server.
fn lock_changing_within(within: Duration) -> Option<std::sync::MutexGuard<'static, ()>> {
    let deadline = Instant::now() + within;
    loop {
        match CHANGING.try_lock() {
            Ok(g) => return Some(g),
            Err(std::sync::TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() { return None; }
                std::thread::sleep(left.min(Duration::from_millis(5)));
            }
        }
    }
}

fn leave_route(core: &Core, query: &HashMap<String, String>) -> Result<Value, Fail> {
    let budget = leave_wait(query);
    let started = Instant::now();
    let code = {
        let _guard = lock_changing_within(budget).ok_or_else(|| Fail::server("The room is busy; try again."))?;
        let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
        if node.is_host() {
            let code = { let s = node.shared.lock().unwrap_or_else(|e| e.into_inner()); match &s.me { Me::Host(h) => h.code.clone(), _ => String::new() } };
            node.end_room()?;
            clear_session(&node);
            code
        } else {
            node.leave_guest();
            clear_session(&node);
            String::new()
        }
    };
    if !code.is_empty() {
        let left = budget.saturating_sub(started.elapsed());
        if left.is_zero() {
            remember_pending(&cleanup_path(), &code);
        } else {
            let _ = delete_room_within(core, &cleanup_path(), &code, left);
        }
    }
    Ok(json!({ "ok": true }))
}

/// Starts one background retry of the host-room cleanups stored at `path` with `core`, unless one is already running.
/// Nothing starts when no code is pending. Returns whether a retry was started.
pub(crate) fn retry_cleanup(core: &Arc<Core>, path: &Path) -> bool {
    static CLEANUP_BUSY: AtomicBool = AtomicBool::new(false);
    if load_pending(path).is_empty() || CLEANUP_BUSY.swap(true, Ordering::SeqCst) { return false; }
    let (core, path) = (core.clone(), path.to_path_buf());
    let spawned = std::thread::Builder::new().name("core-room-cleanup".into()).spawn(move || {
        let _ = retry_pending(&core, &path);
        CLEANUP_BUSY.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() { CLEANUP_BUSY.store(false, Ordering::SeqCst); return false; }
    true
}

/// A live frame from the account server. With no room open this does nothing and starts nothing.
pub(crate) fn heard(core: &Arc<Core>, text: &str) {
    retry_cleanup(core, &cleanup_path());
    if !text.contains("\"t\":\"room\"") { return; }
    let Some(node) = current_node() else { return; };
    node.heard(text);
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "ABCD23";

    /// Rooms are real nodes talking to each other, against real clocks. A handful of them at once, beside a thousand other
    /// tests, starve each other: two tests at a time have one, each until its thread ends.
    struct Turn;
    static TURNS: (Mutex<u8>, Condvar) = (Mutex::new(2), Condvar::new());
    impl Turn {
        fn take() -> Turn {
            let mut left = TURNS.1.wait_while(TURNS.0.lock().unwrap_or_else(|e| e.into_inner()), |left| *left == 0).unwrap_or_else(|e| e.into_inner());
            *left -= 1;
            Turn
        }
    }
    impl Drop for Turn {
        fn drop(&mut self) { *TURNS.0.lock().unwrap_or_else(|e| e.into_inner()) += 1; TURNS.1.notify_one(); }
    }
    thread_local! { static MINE: Turn = Turn::take(); }

    fn host() -> Arc<Node> {
        MINE.with(|_| ());
        let net = Net::start(RelayMode::Disabled, false).unwrap();
        Node::host(net, "host", "Host", "pc", CODE, 0)
    }

    fn guest(id: &str, name: &str) -> Arc<Node> {
        let net = Net::start(RelayMode::Disabled, false).unwrap();
        Node::guest(net, id, name, "phone", CODE)
    }

    fn wait_for(node: &Arc<Node>, what: &str, mut ok: impl FnMut(&Value) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let snap = node.snapshot();
            if ok(&snap) { return; }
            assert!(Instant::now() < deadline, "timed out waiting for {what}; state {snap}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn hook(f: impl Fn(&str, &str) -> Result<String, Fail> + Send + Sync + 'static) -> Option<Arc<dyn Fn(&str, &str) -> Result<String, Fail> + Send + Sync>> {
        Some(Arc::new(f) as Arc<dyn Fn(&str, &str) -> Result<String, Fail> + Send + Sync>)
    }

    fn wait_stopped(node: &Arc<Node>) {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !node.net.is_stopped() {
            assert!(Instant::now() < deadline, "the endpoint did not stop; state {}", node.snapshot());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn knock_as(host: &Arc<Node>, guest: &Arc<Node>, ask: &str, name: &str, user: &str) -> String {
        let hello = guest.make_hello().unwrap();
        let frame = json!({ "t": "room", "what": "knock", "code": CODE, "from": { "user": user, "name": name }, "ask": ask, "hello": hello });
        host.heard(&frame.to_string());
        hello
    }

    fn knock(host: &Arc<Node>, guest: &Arc<Node>, ask: &str, name: &str) -> String {
        let user = guest.snapshot()["you"].as_str().unwrap().to_string();
        knock_as(host, guest, ask, name, &user)
    }

    fn reply_frame(host: &Arc<Node>, ask: &str) -> String {
        let reply = host.plan_answer(ask, true).unwrap();
        let text = reply.reply.clone().unwrap();
        host.commit_answer(reply).unwrap();
        text
    }

    fn answer(guest: &Arc<Node>, ask: &str, reply: &str, before_ask: bool) {
        let frame = json!({ "t": "room", "what": "answer", "ask": ask, "reply": reply }).to_string();
        if before_ask {
            guest.heard(&frame);
            guest.set_ask(ask);
        } else {
            guest.set_ask(ask);
            guest.heard(&frame);
        }
    }

    fn joined(host: &Arc<Node>, guest: &Arc<Node>, ask: &str, name: &str) {
        knock(host, guest, ask, name);
        let reply = reply_frame(host, ask);
        answer(guest, ask, &reply, false);
        wait_for(guest, "guest joined", |s| s["state"] == "joined");
        wait_for(host, "host sees the guest", |s| {
            s["view"]["members"].as_array().is_some_and(|m| m.iter().any(|x| x["name"] == name && x["here"] == true))
        });
    }

    fn seat(host: &Arc<Node>, name: &str) -> Option<Value> {
        let snap = host.snapshot();
        let members = snap["view"]["members"].as_array()?;
        members.iter().find(|m| m["name"] == name).cloned()
    }

    fn playing_media() -> Value {
        json!({ "kind": "movie", "ids": [["tmdb", "123"]], "title": "Film", "runtimeMs": 600_000 })
    }

    fn view_with_playback() -> View {
        let media = Media {
            kind: super::super::state::Kind::Movie, ids: vec![("tmdb".into(), "123".into())], title: "Film".into(),
            year: None, season: None, episode: None, runtime_ms: 600_000, channel: None,
        };
        View {
            id: "room".into(), title: "Film".into(), code: CODE.into(),
            members: vec![Member { id: "host".into(), name: "Host".into(), host: true, here: true, has: Has::None, device: "pc".into() }],
            playback: super::super::state::Playback {
                media: Some(media), playing: true, at_ms: 0, host_ms: 0, seq: 1, by: "host".into(),
                what: super::super::state::What::Started,
            },
            host_only: false, sharing: super::super::state::Sharing::default(), seq: 1,
        }
    }

    fn follower_is_kept(node: &Arc<Node>) -> bool {
        let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        match &s.me { Me::Guest(g) => g.follower.wanted(clock(), 0).is_some(), _ => false }
    }

    fn probe(node: &Arc<Node>, addr: EndpointAddr, auth: Value) -> Option<bool> {
        let end = node.net.end.clone();
        node.net.run(async move {
            let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(4), end.connect(addr, ALPN)).await else { return None; };
            let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(Duration::from_secs(4), conn.open_bi()).await else { return None; };
            let bytes = frame_bytes(&auth);
            match tokio::time::timeout(Duration::from_secs(4), write_frame(&mut send, &bytes)).await {
                Ok(Ok(())) => {}
                _ => return None,
            }
            let got = match tokio::time::timeout(Duration::from_secs(4), read_frame(&mut recv, 1024)).await {
                Ok(Ok(Some(b))) => b,
                _ => return None,
            };
            let ack: Ack = serde_json::from_slice(&got).ok()?;
            let _ = conn.close(0u8.into(), b"probe");
            Some(ack.ok)
        })
    }

    #[test]
    fn a_guest_joins_talks_and_the_knock_is_shown_to_the_host() {
        let h = host();
        let g = guest("g0000001", "Ada");
        knock(&h, &g, "ask-1", "Ada");
        let seen = h.snapshot();
        assert_eq!(seen["knocks"].as_array().unwrap().len(), 1);
        assert_eq!(seen["knocks"][0]["ask"], "ask-1");
        assert_eq!(seen["knocks"][0]["from"]["name"], "Ada");
        assert!(!seen.to_string().contains("secret") && !seen.to_string().contains("addr"), "the hello stays off the local snapshot");
        let reply = reply_frame(&h, "ask-1");
        // An answer that arrives before the join request's own answer is remembered, not lost.
        answer(&g, "ask-1", &reply, true);
        wait_for(&g, "guest joined", |s| s["state"] == "joined");
        wait_for(&h, "host sees the guest", |s| s["view"]["members"].as_array().is_some_and(|m| m.len() == 2));
        let hv = h.snapshot();
        let gv = g.snapshot();
        assert_eq!(hv["view"]["members"][1]["name"], "Ada");
        assert_eq!(gv["view"]["members"].as_array().unwrap().len(), 2);
        g.chat("hello host").unwrap();
        wait_for(&h, "host hears chat", |s| s["chat"].as_array().is_some_and(|c| c.last().is_some_and(|m| m["text"] == "hello host")));
        wait_for(&g, "guest hears its own chat", |s| s["chat"].as_array().is_some_and(|c| c.last().is_some_and(|m| m["text"] == "hello host")));
        h.chat("hello guest").unwrap();
        wait_for(&g, "guest hears host chat", |s| s["chat"].as_array().is_some_and(|c| c.last().is_some_and(|m| m["text"] == "hello guest")));
        g.react("heart").unwrap();
        wait_for(&h, "host sees reaction", |s| s["reaction"]["what"] == "heart");
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn the_host_lets_a_guest_in_before_the_account_server_answers() {
        let h = host();
        let g = guest("g0000006", "Ada");
        knock(&h, &g, "ask-push", "Ada");
        let result = answer_knock_with(&h, "ask-push", true, |ask, reply| {
            let frame = json!({ "t": "room", "what": "answer", "ask": ask, "reply": reply }).to_string();
            g.set_ask(ask);
            g.heard(&frame);
            // The guest dials while the push is still in flight: the admission must already be valid.
            wait_for(&g, "guest joins during the push", |s| s["state"] == "joined");
            Ok(json!({ "ok": true }))
        });
        assert!(result.is_ok(), "{result:?}");
        wait_for(&h, "host sees the guest", |s| s["view"]["members"].as_array().is_some_and(|m| m.len() == 2));
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_connection_without_the_right_secret_is_refused_and_changes_nothing() {
        let h = host();
        let g = guest("g0000002", "Bea");
        let hello = knock(&h, &g, "ask-2", "Bea");
        let reply = reply_frame(&h, "ask-2");
        let hello_v: Value = serde_json::from_str(&hello).unwrap();
        let reply_v: Value = serde_json::from_str(&reply).unwrap();
        let bad = guest("intruder", "Mallory");
        let wrong_guest = json!({ "guest": "not-the-secret", "reply": reply_v["secret"], "id": "g0000002" });
        assert_eq!(probe(&bad, h.net.addr(), wrong_guest), Some(false), "a wrong guest secret is refused");
        let wrong_reply = json!({ "guest": hello_v["secret"], "reply": "not-the-host-secret", "id": "g0000002" });
        assert_eq!(probe(&bad, h.net.addr(), wrong_reply), Some(false), "a wrong host secret is refused");
        assert_eq!(h.snapshot()["view"]["members"].as_array().unwrap().len(), 1, "no member was admitted");
        answer(&g, "ask-2", &reply, false);
        wait_for(&g, "the real guest still joins", |s| s["state"] == "joined");
        wait_for(&h, "host sees only the real guest", |s| s["view"]["members"].as_array().is_some_and(|m| m.len() == 2 && m.iter().all(|x| x["id"] != "intruder")));
        bad.shutdown_for_test();
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_member_who_drops_comes_back_by_itself_to_the_same_seat() {
        let h = host();
        let g = guest("g0000003", "Cy");
        joined(&h, &g, "ask-3", "Cy");
        let before = seat(&h, "Cy").unwrap()["id"].as_str().unwrap().to_string();
        let local = g.snapshot()["you"].as_str().unwrap().to_string();
        assert_eq!(before, local, "the guest's seat id is the host's assigned id, not its hello id");
        let h2 = h.clone();
        let weak_g = Arc::downgrade(&g);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_hook = gate.clone();
        g.set_join_hook(hook(move |code: &str, hello: &str| {
            // Hold the rejoin answer until the test has seen the guest drop, so the old state can't pass for a rejoin.
            {
                let (lock, cv) = &*gate_hook;
                let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
                let deadline = Instant::now() + Duration::from_secs(8);
                while !*open {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() { return Err(Fail::server("the test gate timed out")); }
                    let (guard, _) = cv.wait_timeout(open, left).unwrap_or_else(|e| e.into_inner());
                    open = guard;
                }
            }
            let g2 = weak_g.upgrade().ok_or_else(|| Fail::server("gone"))?;
            let hello_v: Value = serde_json::from_str(hello).map_err(|_| Fail::bad("bad hello"))?;
            let user = hello_v["id"].as_str().unwrap_or("").to_string();
            let ask = "resume-1".to_string();
            let frame = json!({ "t": "room", "what": "knock", "code": code, "from": { "user": user, "name": "Cy" }, "ask": ask, "hello": hello });
            h2.heard(&frame.to_string());
            let reply = h2.plan_answer(&ask, true)?;
            h2.reserve_answer(&reply)?;
            let text = reply.reply.clone().ok_or_else(|| Fail::server("no reply"))?;
            h2.finish_answer(reply);
            let ans = json!({ "t": "room", "what": "answer", "ask": ask, "reply": text }).to_string();
            g2.heard(&ans);
            Ok(ask)
        }));
        g.disconnect();
        wait_for(&g, "the guest notices the drop", |s| s["state"] == "reconnecting");
        wait_for(&h, "the host marks the seat away", |s| {
            s["view"]["members"].as_array().is_some_and(|m| m.len() == 2 && m.iter().any(|x| x["name"] == "Cy" && x["here"] == false))
        });
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        wait_for(&g, "the guest comes back by itself", |s| s["state"] == "joined");
        wait_for(&h, "host sees the same seat here again", |s| {
            s["view"]["members"].as_array().is_some_and(|m| m.len() == 2 && m.iter().all(|x| x["here"] == true))
        });
        let after = seat(&h, "Cy").unwrap()["id"].as_str().unwrap().to_string();
        assert_eq!(before, after, "the same seat is reclaimed");
        assert_eq!(g.snapshot()["view"]["members"].as_array().unwrap().len(), 2, "no second seat was made");
        g.set_join_hook(None);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_guest_that_reconnects_while_buffering_is_not_held_back_for_ever() {
        let h = host();
        let g = guest("g0000210", "Ada");
        let other = guest("g0000211", "Bea");
        joined(&h, &g, "ask-stall", "Ada");
        joined(&h, &other, "ask-stall-other", "Bea");
        h.play(&json!({ "media": playing_media(), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "the guest has a synced timeline", |s| !s["sync"].is_null() && !s["view"].is_null());
        wait_for(&other, "the second guest has a synced timeline", |s| !s["sync"].is_null() && !s["view"].is_null());
        g.set_waiting(true).unwrap();
        assert!(g.snapshot()["sync"].is_null(), "buffering holds the room's target back");
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_hook = gate.clone();
        let h2 = h.clone();
        let weak_g = Arc::downgrade(&g);
        g.set_join_hook(hook(move |code: &str, hello: &str| {
            {
                let (lock, cv) = &*gate_hook;
                let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
                let deadline = Instant::now() + Duration::from_secs(8);
                while !*open {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() { return Err(Fail::server("the test gate timed out")); }
                    let (guard, _) = cv.wait_timeout(open, left).unwrap_or_else(|e| e.into_inner());
                    open = guard;
                }
            }
            let g2 = weak_g.upgrade().ok_or_else(|| Fail::server("gone"))?;
            let hello_v: Value = serde_json::from_str(hello).map_err(|_| Fail::bad("bad hello"))?;
            let user = hello_v["id"].as_str().unwrap_or("").to_string();
            let ask = "resume-stall".to_string();
            let frame = json!({ "t": "room", "what": "knock", "code": code, "from": { "user": user, "name": "Ada" }, "ask": ask, "hello": hello });
            h2.heard(&frame.to_string());
            let reply = h2.plan_answer(&ask, true)?;
            h2.reserve_answer(&reply)?;
            let text = reply.reply.clone().ok_or_else(|| Fail::server("no reply"))?;
            h2.finish_answer(reply);
            let ans = json!({ "t": "room", "what": "answer", "ask": ask, "reply": text }).to_string();
            g2.heard(&ans);
            Ok(ask)
        }));
        g.disconnect();
        wait_for(&g, "the guest notices the drop", |s| s["state"] == "reconnecting");
        assert!(!g.snapshot()["sync"].is_null(), "losing the link clears the waiting flag instead of hiding the timeline");
        // The client may send another waiting update while reconnecting; landing must clear it too.
        g.set_waiting(true).unwrap();
        assert!(g.snapshot()["sync"].is_null());
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        wait_for(&g, "the guest rejoins and sees the room's target again", |s| s["state"] == "joined" && !s["sync"].is_null());
        g.set_join_hook(None);
        g.shutdown_for_test();
        other.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_guest_that_cannot_get_back_says_so_and_closes_its_endpoint() {
        let h = host();
        let g = guest("g0000007", "Cy");
        joined(&h, &g, "ask-7", "Cy");
        h.play(&json!({ "media": playing_media(), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "the guest is playing and synced", |s| !s["sync"].is_null() && !s["view"].is_null());
        g.chat("old words").unwrap();
        wait_for(&g, "the guest has chat", |s| s["chat"].as_array().is_some_and(|c| c.len() == 1));
        g.set_join_hook(hook(|_: &str, _: &str| Err(Fail::not_found("That room has ended."))));
        g.disconnect();
        wait_for(&g, "the guest gives up and says why", |s| s["state"] == "failed" && s["open"] == false && s["error"] == "That room has ended.");
        let gone = g.snapshot();
        assert!(gone["view"].is_null(), "a failed rejoin keeps no room view");
        assert!(gone["sync"].is_null(), "a failed rejoin keeps no clock sync");
        assert_eq!(gone["chat"].as_array().map_or(1, |c| c.len()), 0, "a failed rejoin keeps no chat");
        assert!(!follower_is_kept(&g), "the follower itself is cleared, not only hidden");
        wait_stopped(&g);
        g.set_join_hook(None);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_guest_told_no_is_refused_and_its_endpoint_closes() {
        let h = host();
        let g = guest("g0000008", "Bea");
        knock(&h, &g, "ask-no", "Bea");
        let plan = h.plan_answer("ask-no", false).unwrap();
        h.commit_answer(plan).unwrap();
        g.set_ask("ask-no");
        let ans = json!({ "t": "room", "what": "answer", "ask": "ask-no", "reply": Value::Null }).to_string();
        g.heard(&ans);
        wait_for(&g, "the guest is refused", |s| s["state"] == "refused" && s["open"] == false);
        wait_stopped(&g);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_guest_cannot_take_the_hosts_seat_or_another_members() {
        let h = host();
        let a = guest("g0000001", "Ana");
        joined(&h, &a, "ask-8", "Ana");
        let host_id = h.snapshot()["view"]["members"].as_array().unwrap().iter().find(|m| m["host"] == true).unwrap()["id"].as_str().unwrap().to_string();
        let a_seat = seat(&h, "Ana").unwrap()["id"].as_str().unwrap().to_string();
        // Bob's changed client claims Ana's id in its hello, and the host's id in another knock.
        let b = guest(&a_seat, "Bob");
        let local = b.snapshot()["you"].as_str().unwrap().to_string();
        let mut hello: Value = serde_json::from_str(&b.make_hello().unwrap()).unwrap();
        hello["id"] = json!(host_id);
        let frame = json!({ "t": "room", "what": "knock", "code": CODE, "from": { "user": local, "name": "Bob" }, "ask": "spoof-host", "hello": hello.to_string() });
        h.heard(&frame.to_string());
        assert_eq!(h.snapshot()["knocks"].as_array().unwrap().len(), 0, "the host refuses its own id");
        knock_as(&h, &b, "spoof-seat", "Bob", &local);
        let reply = reply_frame(&h, "spoof-seat");
        answer(&b, "spoof-seat", &reply, false);
        wait_for(&b, "Bob joins", |s| s["state"] == "joined");
        wait_for(&h, "host has three members", |s| s["view"]["members"].as_array().is_some_and(|m| m.len() == 3));
        let hv = h.snapshot();
        let members = hv["view"]["members"].as_array().unwrap();
        let host = members.iter().find(|m| m["id"] == host_id.as_str()).unwrap();
        assert_eq!(host["host"], true);
        assert_eq!(host["name"], "Host", "the host's seat was not renamed or taken");
        let ana = members.iter().find(|m| m["name"] == "Ana").unwrap();
        assert_eq!(ana["id"], a_seat, "Ana's seat was not taken");
        let bob = members.iter().find(|m| m["name"] == "Bob").unwrap();
        assert_ne!(bob["id"], host_id);
        assert_ne!(bob["id"], a_seat);
        assert_ne!(bob["id"], local, "the host assigns the seat");
        b.shutdown_for_test();
        a.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_member_who_stays_away_is_removed_by_the_hosts_tick() {
        let h = host();
        let g = guest("g0000010", "Cy");
        joined(&h, &g, "ask-10", "Cy");
        let gid = seat(&h, "Cy").unwrap()["id"].as_str().unwrap().to_string();
        g.set_join_hook(hook(|_: &str, _: &str| Err(Fail::not_found("That room has ended."))));
        g.disconnect();
        wait_for(&h, "host marks the guest away", |s| {
            s["view"]["members"].as_array().is_some_and(|m| m.len() == 2 && m[1]["here"] == false)
        });
        // Move the host's room clock past the minute the seat is kept; the scheduled tick must expire it.
        h.set_offset(60_001);
        wait_for(&h, "the tick removes the gone seat", |s| {
            s["view"]["members"].as_array().is_some_and(|m| m.len() == 1 && m.iter().all(|x| x["id"] != gid.as_str()))
        });
        g.set_join_hook(None);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn the_host_leaving_ends_the_room_and_clears_every_members_state() {
        let h = host();
        let g = guest("g0000004", "Dee");
        joined(&h, &g, "ask-5", "Dee");
        g.chat("bye").unwrap();
        wait_for(&h, "host hears the last chat", |s| s["chat"].as_array().is_some_and(|c| !c.is_empty()));
        h.end_room().unwrap();
        wait_for(&g, "guest sees the room ended", |s| s["ended"] == true && s["state"] == "ended" && s["view"].is_null());
        let gs = g.snapshot();
        assert_eq!(gs["chat"].as_array().map_or(1, |c| c.len()), 0, "chat is cleared when the room ends");
        assert_eq!(h.snapshot()["ended"], true);
        assert_eq!(h.snapshot()["open"], false);
        wait_stopped(&g);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn eight_members_fit_and_the_ninth_is_told_the_room_is_full() {
        let h = host();
        let mut all = Vec::new();
        for i in 0..7 {
            let id = format!("g{i:07}");
            let name = format!("Guest {i}");
            let g = guest(&id, &name);
            let ask = format!("ask-{}", i + 1);
            joined(&h, &g, &ask, &name);
            all.push(g);
        }
        assert_eq!(h.snapshot()["view"]["members"].as_array().unwrap().len(), 8);
        let nine = guest("g0000009", "Guest 9");
        knock(&h, &nine, "ask-9", "Guest 9");
        let reply = reply_frame(&h, "ask-9");
        answer(&nine, "ask-9", &reply, false);
        wait_for(&nine, "the ninth hears full", |s| s["refusal"] == "full" && s["open"] == false);
        wait_stopped(&nine);
        let hv = h.snapshot();
        let members = hv["view"]["members"].as_array().unwrap();
        assert_eq!(members.len(), 8);
        assert!(members.iter().all(|m| m["name"] != "Guest 9"));
        nine.shutdown_for_test();
        for g in all { g.shutdown_for_test(); }
        h.shutdown_for_test();
    }

    #[test]
    fn a_failed_auth_write_sends_the_guest_back_to_rejoin_not_forever_connecting() {
        let h = host();
        let g = guest("g0000011", "Ada");
        g.fail_auth.store(true, Ordering::SeqCst);
        g.set_join_hook(hook(|_: &str, _: &str| Err(Fail::not_found("That room has ended."))));
        knock(&h, &g, "ask-11", "Ada");
        let reply = reply_frame(&h, "ask-11");
        answer(&g, "ask-11", &reply, false);
        wait_for(&g, "the guest fails and closes after the bad handshake", |s| {
            s["state"] == "failed" && s["open"] == false && s["view"].is_null() && s["sync"].is_null()
        });
        wait_stopped(&g);
        g.set_join_hook(None);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_hello_that_cannot_be_sent_clears_the_connection_and_rejoins() {
        let h = host();
        let g = guest("g0000012", "Ada");
        g.fail_hello.store(true, Ordering::SeqCst);
        // Hold the rejoin knock so the guest stays reconnecting while the test checks what the failed hello left.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let hold = gate.clone();
        g.set_join_hook(hook(move |_: &str, _: &str| {
            let (lock, cv) = &*hold;
            let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*open { open = cv.wait(open).unwrap_or_else(|e| e.into_inner()); }
            Err(Fail::not_found("That room has ended."))
        }));
        knock(&h, &g, "ask-12", "Ada");
        let reply = reply_frame(&h, "ask-12");
        answer(&g, "ask-12", &reply, false);
        wait_for(&g, "the guest is reconnecting after the unsent hello", |s| s["state"] == "reconnecting" && s["open"] == true);
        let stored = {
            let s = g.shared.lock().unwrap_or_else(|e| e.into_inner());
            match &s.me { Me::Guest(gs) => gs.conn.is_some() || gs.tx.is_some(), _ => true }
        };
        assert!(!stored, "a failed hello leaves no connection or sender behind while reconnecting");
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        wait_for(&g, "the guest fails and closes after the rejoin is refused", |s| {
            s["state"] == "failed" && s["open"] == false && s["view"].is_null() && s["sync"].is_null()
        });
        wait_stopped(&g);
        g.set_join_hook(None);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_guest_learns_the_hosts_clock_soon_after_joining() {
        let h = host();
        let g = guest("g0000013", "Ada");
        joined(&h, &g, "ask-13", "Ada");
        h.play(&json!({ "media": playing_media(), "playing": true, "atMs": 0 })).unwrap();
        let deadline = Instant::now() + Duration::from_millis(1200);
        loop {
            let snap = g.snapshot();
            if !snap["sync"].is_null() { break; }
            assert!(Instant::now() < deadline, "the guest waited for its first clock sync; state {snap}");
            std::thread::sleep(Duration::from_millis(10));
        }
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_pong_that_sets_the_clock_wakes_the_long_poll() {
        let g = guest("g0000014", "Ada");
        let pings = Arc::new(Mutex::new(HashMap::new()));
        g.guest_down(Down::View(view_with_playback()), &pings);
        let since = g.snapshot()["rev"].as_u64().unwrap();
        assert!(g.snapshot()["sync"].is_null(), "no sync before a pong");
        // A clearly slower first trip is not the one the follower keeps, so the second pong really moves the clock.
        pings.lock().unwrap_or_else(|e| e.into_inner()).insert(1, clock().saturating_sub(30_000));
        g.guest_down(Down::Pong { n: 1, host_ms: 5_000 }, &pings);
        let snap = g.snapshot_for_wait(since, Instant::now() + Duration::from_millis(50)).unwrap();
        assert_ne!(snap["rev"].as_u64(), Some(since), "a pong that sets the clock bumps rev");
        assert!(!snap["sync"].is_null(), "the long poll returns the new sync");
        let before = snap["rev"].as_u64().unwrap();
        let first_at = snap["sync"]["atMs"].as_i64().unwrap();
        pings.lock().unwrap_or_else(|e| e.into_inner()).insert(2, clock());
        g.guest_down(Down::Pong { n: 2, host_ms: 60_000 }, &pings);
        let snap = g.snapshot_for_wait(before, Instant::now() + Duration::from_millis(50)).unwrap();
        assert_ne!(snap["rev"].as_u64(), Some(before), "a pong that moves the clock bumps rev");
        assert!(snap["sync"]["atMs"].as_i64().is_some_and(|at| at > first_at), "the long poll returns the moved sync");
        g.shutdown_for_test();
    }

    #[test]
    fn an_expired_knock_disappears_and_cannot_be_answered() {
        let h = host();
        let g = guest("g0000015", "Ada");
        knock(&h, &g, "ask-old", "Ada");
        {
            let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(host) = &mut s.me else { panic!("expected host") };
            let k = host.pending.get_mut("ask-old").unwrap();
            k.at = Instant::now().checked_sub(KEEP_PENDING + Duration::from_secs(1)).unwrap();
        }
        assert_eq!(h.snapshot()["knocks"].as_array().unwrap().len(), 0, "an expired knock is not listed");
        let err = h.plan_answer("ask-old", true).err().unwrap();
        assert_eq!(err.status, 404, "an expired knock cannot be answered");
        let still_pending = {
            let s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            match &s.me { Me::Host(host) => host.pending.contains_key("ask-old"), _ => true }
        };
        assert!(!still_pending, "the expired knock is removed from the pending list");
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn an_answer_the_server_no_longer_knows_is_forgotten() {
        let h = host();
        let g = guest("g0000016", "Ada");
        knock(&h, &g, "ask-16", "Ada");
        let err = answer_knock_with(&h, "ask-16", true, |_, _| Err(Fail::not_found("That request has gone."))).unwrap_err();
        assert_eq!(err.status, 404);
        assert_eq!(h.snapshot()["knocks"].as_array().unwrap().len(), 0, "a gone knock is removed");
        let left = {
            let s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            match &s.me { Me::Host(host) => !host.admissions.is_empty(), _ => true }
        };
        assert!(!left, "the answer's admission is unreserved too");
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_guest_refused_on_rejoin_keeps_nothing_of_the_old_room() {
        let h = host();
        let g = guest("g0000017", "Dee");
        joined(&h, &g, "ask-17", "Dee");
        h.play(&json!({ "media": playing_media(), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "the guest is playing and synced", |s| !s["sync"].is_null() && !s["view"].is_null());
        g.chat("old words").unwrap();
        wait_for(&g, "the guest has chat", |s| s["chat"].as_array().is_some_and(|c| c.len() == 1));
        let weak_g = Arc::downgrade(&g);
        g.set_join_hook(hook(move |_: &str, _: &str| {
            let g2 = weak_g.upgrade().ok_or_else(|| Fail::server("gone"))?;
            let ans = json!({ "t": "room", "what": "answer", "ask": "resume-17", "reply": Value::Null }).to_string();
            g2.heard(&ans);
            Ok("resume-17".to_string())
        }));
        g.disconnect();
        wait_for(&g, "the refused guest keeps nothing", |s| {
            s["state"] == "refused" && s["open"] == false && s["view"].is_null() && s["sync"].is_null()
                && s["chat"].as_array().is_some_and(|c| c.is_empty()) && s["reaction"].is_null()
        });
        assert!(!follower_is_kept(&g), "the old follower is cleared");
        wait_stopped(&g);
        g.set_join_hook(None);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_guest_given_an_unreadable_answer_on_rejoin_keeps_nothing() {
        let h = host();
        let g = guest("g0000018", "Dee");
        joined(&h, &g, "ask-18", "Dee");
        h.play(&json!({ "media": playing_media(), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "the guest is playing and synced", |s| !s["sync"].is_null() && !s["view"].is_null());
        g.chat("old words").unwrap();
        wait_for(&g, "the guest has chat", |s| s["chat"].as_array().is_some_and(|c| c.len() == 1));
        let weak_g = Arc::downgrade(&g);
        g.set_join_hook(hook(move |_: &str, _: &str| {
            let g2 = weak_g.upgrade().ok_or_else(|| Fail::server("gone"))?;
            let ans = json!({ "t": "room", "what": "answer", "ask": "resume-18", "reply": "not json" }).to_string();
            g2.heard(&ans);
            Ok("resume-18".to_string())
        }));
        g.disconnect();
        wait_for(&g, "the failed guest keeps nothing", |s| {
            s["state"] == "failed" && s["open"] == false && s["view"].is_null() && s["sync"].is_null()
                && s["chat"].as_array().is_some_and(|c| c.is_empty()) && s["reaction"].is_null()
        });
        assert!(!follower_is_kept(&g), "the old follower is cleared");
        wait_stopped(&g);
        g.set_join_hook(None);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_guest_told_full_keeps_no_view_chat_or_sync() {
        let g = guest("g0000019", "Fay");
        let pings = Arc::new(Mutex::new(HashMap::new()));
        assert!(!g.guest_down(Down::View(view_with_playback()), &pings));
        assert!(!g.guest_down(Down::Chat { from: "g".into(), name: "Fay".into(), text: "hi".into(), at: 1 }, &pings));
        assert!(!g.guest_down(Down::React { from: "g".into(), name: "Fay".into(), what: "heart".into() }, &pings));
        pings.lock().unwrap_or_else(|e| e.into_inner()).insert(1, clock().saturating_sub(4));
        assert!(!g.guest_down(Down::Pong { n: 1, host_ms: 5_000 }, &pings));
        assert!(!g.snapshot()["sync"].is_null());
        assert!(!g.guest_down(Down::No { why: No::Full }, &pings));
        let snap = g.snapshot();
        assert_eq!(snap["state"], "refused");
        assert_eq!(snap["refusal"], "full");
        assert!(snap["view"].is_null());
        assert!(snap["sync"].is_null());
        assert_eq!(snap["chat"].as_array().map_or(1, |c| c.len()), 0);
        assert!(snap["reaction"].is_null());
        assert!(!follower_is_kept(&g));
        g.shutdown_for_test();
    }

    #[test]
    fn a_snapshot_outside_the_room_shows_no_view_or_sync() {
        let g = guest("g0000020", "Fay");
        for status in [GuestStatus::Waiting, GuestStatus::Connecting, GuestStatus::Refused, GuestStatus::Failed, GuestStatus::Ended] {
            {
                let mut s = g.shared.lock().unwrap_or_else(|e| e.into_inner());
                let Me::Guest(gs) = &mut s.me else { panic!("expected guest") };
                let v = view_with_playback();
                gs.status = status;
                gs.follower.playback(v.playback.clone());
                gs.view = Some(v);
                gs.follower.pong(1, 100, 110, 5_000);
            }
            assert!(follower_is_kept(&g), "the follower would show sync in a joined room");
            let snap = g.snapshot();
            assert!(snap["view"].is_null(), "{} must not show a view", status.name());
            assert!(snap["sync"].is_null(), "{} must not show sync", status.name());
        }
        g.shutdown_for_test();
    }

    #[test]
    fn a_slow_peers_queue_is_bounded_and_state_frames_coalesce() {
        let h = host();
        let client = Net::start(RelayMode::Disabled, false).unwrap();
        let conn = connect_from(&client, h.net.addr());
        let out = Outbox::new();
        {
            let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(hh) = &mut s.me else { panic!("expected host") };
            hh.conns.insert("slow".into(), Link { out: out.clone(), token: 1, conn });
        }
        h.play(&json!({ "media": playing_media(), "playing": true, "atMs": 0 })).unwrap();
        for i in 0..80 {
            h.play(&json!({ "media": playing_media(), "playing": i % 2 == 0, "atMs": 0 })).unwrap();
        }
        let (len, bytes, kinds) = {
            let i = out.inner.lock().unwrap_or_else(|e| e.into_inner());
            (i.queue.len(), i.bytes, i.queue.iter().map(|q| q.kind).collect::<Vec<_>>())
        };
        assert!(len <= 2, "superseded views and playbacks coalesce; queue {kinds:?}");
        assert!(bytes <= OUT_MOST && bytes < 16 * 1024, "the queue stays small: {bytes}");
        for i in 0..700 {
            deliver_host(&h, vec![(To::One("slow".into()), Down::Chat { from: "h".into(), name: "Host".into(), text: format!("{}{i}", "x".repeat(400)), at: i })]);
        }
        let (bytes, closed, len) = {
            let i = out.inner.lock().unwrap_or_else(|e| e.into_inner());
            (i.bytes, i.closed, i.queue.len())
        };
        assert!(closed && len == 0 && bytes == 0, "overflowing the byte budget drops the peer's queue");
        client.stop_join();
        h.shutdown_for_test();
    }

    fn connect_from(net: &Arc<Net>, addr: EndpointAddr) -> Connection {
        let end = net.end.clone();
        net.run(async move {
            match tokio::time::timeout(Duration::from_secs(4), end.connect(addr, ALPN)).await {
                Ok(Ok(conn)) => conn,
                _ => panic!("could not connect to the test endpoint"),
            }
        })
    }

    #[test]
    fn a_full_room_does_not_register_a_connection_before_its_hello() {
        let h = host();
        let mut all = Vec::new();
        for i in 0..7 {
            let id = format!("g{:07}", i + 30);
            let name = format!("G{i}");
            let g = guest(&id, &name);
            let ask = format!("ask-full-{}", i + 1);
            joined(&h, &g, &ask, &name);
            all.push(g);
        }
        let nine = guest("g0000099", "Nine");
        let hello = knock(&h, &nine, "ask-nine", "Nine");
        let reply = reply_frame(&h, "ask-nine");
        let hv: Value = serde_json::from_str(&hello).unwrap();
        let rv: Value = serde_json::from_str(&reply).unwrap();
        let auth = json!({ "guest": hv["secret"], "reply": rv["secret"], "id": hv["id"] });
        let raw = Net::start(RelayMode::Disabled, false).unwrap();
        let addr = h.net.addr();
        let keep = h.clone();
        let raw_end = raw.end.clone();
        let got = raw.run(async move {
            let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(4), raw_end.connect(addr, ALPN)).await else { return None; };
            let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(Duration::from_secs(4), conn.open_bi()).await else { return None; };
            let auth_bytes = frame_bytes(&auth);
            write_frame(&mut send, &auth_bytes).await.ok()?;
            let ack_bytes = read_frame(&mut recv, HELLO_MOST).await.ok()??;
            let ack: Ack = serde_json::from_slice(&ack_bytes).ok()?;
            tokio::time::sleep(Duration::from_millis(100)).await;
            let after_ack = {
                let s = keep.shared.lock().unwrap_or_else(|e| e.into_inner());
                match &s.me { Me::Host(h) => h.conns.len(), _ => 0 }
            };
            let hello_bytes = frame_bytes(&Up::Hello { name: "Nine".into(), device: "phone".into() });
            write_frame(&mut send, &hello_bytes).await.ok()?;
            let no_bytes = read_frame(&mut recv, MOST).await.ok()??;
            let down: Down = serde_json::from_slice(&no_bytes).ok()?;
            let after_hello = {
                let s = keep.shared.lock().unwrap_or_else(|e| e.into_inner());
                match &s.me { Me::Host(h) => h.conns.len(), _ => 0 }
            };
            conn.close(0u8.into(), b"test");
            Some((ack.ok, after_ack, matches!(down, Down::No { why: No::Full }), after_hello))
        });
        raw.stop_join();
        let (ok, after_ack, full, after_hello) = got.expect("raw connection answered");
        assert!(ok, "the answer still authenticates");
        assert_eq!(after_ack, 7, "the room is full, so no broadcast recipient is registered before Hello");
        assert!(full && after_hello == 7, "the ninth member is refused and never becomes a connection");
        nine.shutdown_for_test();
        for g in all { g.shutdown_for_test(); }
        h.shutdown_for_test();
    }

    #[test]
    fn a_connection_that_never_says_hello_is_closed() {
        let h = host();
        let g = guest("g0000100", "Ada");
        let hello = knock(&h, &g, "ask-hi", "Ada");
        let reply = reply_frame(&h, "ask-hi");
        let hv: Value = serde_json::from_str(&hello).unwrap();
        let rv: Value = serde_json::from_str(&reply).unwrap();
        let auth = json!({ "guest": hv["secret"], "reply": rv["secret"], "id": hv["id"] });
        let raw = Net::start(RelayMode::Disabled, false).unwrap();
        let addr = h.net.addr();
        let raw_end = raw.end.clone();
        let verdict = raw.run(async move {
            let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(4), raw_end.connect(addr, ALPN)).await else { return None; };
            let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(Duration::from_secs(4), conn.open_bi()).await else { return None; };
            let auth_bytes = frame_bytes(&auth);
            write_frame(&mut send, &auth_bytes).await.ok()?;
            let ack_bytes = read_frame(&mut recv, HELLO_MOST).await.ok()??;
            let ack: Ack = serde_json::from_slice(&ack_bytes).ok()?;
            if !ack.ok { return Some(false); }
            // No Hello: the host must drop the pending stream and close it within HELLO_WAIT.
            let closed = matches!(tokio::time::timeout(HELLO_WAIT + Duration::from_secs(2), read_frame(&mut recv, MOST)).await, Ok(_));
            Some(closed)
        });
        raw.stop_join();
        assert_eq!(verdict, Some(true), "a connection without Hello is closed by its deadline");
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_room_ends_at_its_account_lifetime_and_tells_both_sides() {
        let h = host();
        let g = guest("g0000101", "Eve");
        joined(&h, &g, "ask-life", "Eve");
        h.set_expires_in(40);
        wait_for(&h, "the host room expires", |s| s["ended"] == true && s["open"] == false);
        wait_for(&g, "the guest sees the room end", |s| s["state"] == "ended" && s["ended"] == true);
        let snap = h.snapshot();
        assert!(snap["view"].is_null(), "an expired room shows no view");
        assert!(!h.active(), "an expired room is no longer active");
        {
            let s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(hh) = &s.me else { panic!("expected host") };
            assert!(hh.pending.is_empty() && hh.admissions.is_empty() && hh.resumes.is_empty() && hh.conns.is_empty());
        }
        wait_stopped(&h);
        wait_stopped(&g);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_silent_host_triggers_the_heartbeat_deadline_with_bounded_pings() {
        use std::sync::atomic::AtomicUsize;
        let fake = Net::start(RelayMode::Disabled, false).unwrap();
        let addr = fake.end.addr();
        let pings = Arc::new(AtomicUsize::new(0));
        let count = pings.clone();
        let fake_end = fake.end.clone();
        fake.handle.spawn(async move {
            if let Some(incoming) = fake_end.accept().await {
                if let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(2), async { incoming.await }).await {
                    if let Ok((mut send, mut recv)) = conn.accept_bi().await {
                        let _ = read_frame(&mut recv, HELLO_MOST).await;
                        let yes = frame_bytes(&Ack { ok: true, seat: "g-silent".into(), resume: "r-silent".into() });
                        let _ = write_frame(&mut send, &yes).await;
                        let _ = read_frame(&mut recv, MOST).await;
                        loop {
                            match tokio::time::timeout(Duration::from_millis(400), read_frame(&mut recv, MOST)).await {
                                Ok(Ok(Some(b))) => {
                                    if matches!(serde_json::from_slice::<Up>(&b), Ok(Up::Ping { .. })) { count.fetch_add(1, Ordering::SeqCst); }
                                }
                                Ok(_) => break,
                                // Keep the connection open after pings stop; only the guest's deadline may close it.
                                Err(_) => continue,
                            }
                        }
                    }
                }
            }
        });
        let g = guest("g0000102", "Ada");
        let g2 = g.clone();
        let addr2 = addr.clone();
        let started = Instant::now();
        g.net.handle.spawn(async move { guest_dial(g2, addr2, "x".repeat(16), "y".repeat(16)).await; });
        wait_for(&g, "the guest notices the silent host", |s| s["state"] == "reconnecting");
        assert!(started.elapsed() >= HEARTBEAT, "the guest left because of its deadline, not the host closing: {:?}", started.elapsed());
        assert!(pings.load(Ordering::SeqCst) <= PING_KEEP + 2, "only a bounded set of pings was sent: {}", pings.load(Ordering::SeqCst));
        g.leave_guest();
        g.shutdown_for_test();
        fake.stop_join();
    }

    #[test]
    fn a_rejoining_guest_rests_until_its_dial_answers_instead_of_looking_every_15ms() {
        let fake = Net::start(RelayMode::Disabled, false).unwrap();
        let addr = fake.end.addr();
        let fake_end = fake.end.clone();
        fake.handle.spawn(async move {
            if let Some(incoming) = fake_end.accept().await {
                if let Ok(Ok(_conn)) = tokio::time::timeout(Duration::from_secs(4), async { incoming.await }).await {
                    // Keep the dial unanswered and open, so the rejoin stays in its wait meanwhile.
                    tokio::time::sleep(Duration::from_secs(4)).await;
                }
            }
        });
        let g = guest("g0000104", "Ada");
        {
            let mut s = g.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(gu) = &mut s.me else { panic!("a guest node") };
            gu.status = GuestStatus::Reconnecting;
            gu.host_addr = Some(addr);
            gu.resume = Some("r-104".into());
        }
        g.begin_rejoin();
        let deadline = Instant::now() + Duration::from_secs(2);
        while g.rejoin_waits.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "the rejoin never came to rest");
            std::thread::sleep(Duration::from_millis(5));
        }
        let before = g.rejoin_waits.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        let after = g.rejoin_waits.load(Ordering::SeqCst);
        assert!(after <= before + 1, "the rejoin woke {} times in 100 ms while its dial was in flight", after - before);
        g.leave_guest();
        g.shutdown_for_test();
        fake.stop_join();
    }

    #[test]
    fn an_initial_wait_without_an_answer_fails_and_closes_its_endpoint() {
        let g = guest("g0000103", "Ada");
        let _hello = g.make_hello().unwrap();
        g.set_ask("ask-wait");
        arm_wait_deadline(&g, "ask-wait", Duration::from_millis(80));
        wait_for(&g, "the waiting guest gives up", |s| {
            s["state"] == "failed" && s["open"] == false && s["error"].as_str().is_some_and(|e| e.contains("Try again"))
        });
        wait_stopped(&g);
        g.shutdown_for_test();
    }

    #[test]
    fn an_answer_the_guest_did_not_receive_keeps_the_knock_for_another_try() {
        let h = host();
        let g = guest("g0000104", "Ada");
        knock(&h, &g, "ask-lost", "Ada");
        let err = answer_knock_with(&h, "ask-lost", true, |_, _| Ok(json!({ "ok": true, "delivered": false }))).unwrap_err();
        assert_eq!(err.status, 502);
        assert_eq!(h.snapshot()["knocks"].as_array().unwrap().len(), 1, "the host may answer again");
        {
            let s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(hh) = &s.me else { panic!("expected host") };
            assert!(hh.admissions.is_empty(), "the undelivered admission is taken back");
        }
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_joined_guest_resumes_its_seat_without_another_knock() {
        let h = host();
        let g = guest("g0000105", "Cy");
        joined(&h, &g, "ask-resume", "Cy");
        let seat_id = seat(&h, "Cy").unwrap()["id"].as_str().unwrap().to_string();
        assert_eq!(g.snapshot()["you"], seat_id, "the guest uses its authoritative seat id");
        g.disconnect();
        wait_for(&h, "the host accepts the resume credential", |_| h.resumed.load(Ordering::SeqCst) >= 1);
        wait_for(&g, "the guest comes back by resuming", |s| s["state"] == "joined");
        wait_for(&h, "the host sees the same seat here again", |s| {
            s["view"]["members"].as_array().is_some_and(|m| m.len() == 2 && m.iter().all(|x| x["here"] == true))
        });
        assert_eq!(h.snapshot()["knocks"].as_array().unwrap().len(), 0, "no fresh manual knock was made");
        assert_eq!(seat(&h, "Cy").unwrap()["id"], seat_id);
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_newer_knock_from_the_same_seat_supersedes_the_older_one() {
        let h = host();
        let g = guest("g0000106", "Dee");
        let user = g.snapshot()["you"].as_str().unwrap().to_string();
        knock_as(&h, &g, "ask-old", "Dee", &user);
        knock_as(&h, &g, "ask-new", "Dee", &user);
        let knocks = h.snapshot()["knocks"].as_array().unwrap().clone();
        assert_eq!(knocks.len(), 1, "obsolete knocks are deduplicated");
        assert_eq!(knocks[0]["ask"], "ask-new");
        assert_eq!(h.plan_answer("ask-old", true).err().unwrap().status, 404, "the superseded request cannot be answered");
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn an_invitation_uses_the_endpoints_current_address() {
        let g = guest("g0000107", "Ada");
        let hello = g.make_hello().unwrap();
        let hv: Value = serde_json::from_str(&hello).unwrap();
        assert_eq!(hv["addr"], serde_json::to_value(g.net.addr()).unwrap(), "the hello carries the current endpoint address");
        let h = host();
        knock(&h, &g, "ask-route", "Ada");
        let reply = reply_frame(&h, "ask-route");
        let rv: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(rv["addr"], serde_json::to_value(h.net.addr()).unwrap(), "the answer carries the current endpoint address");
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn pending_room_cleanup_survives_a_failure_and_is_forgotten_after_it_succeeds() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("jasktv-room-cleanup-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cleanup.json");
        remember_pending(&path, "WXYZ45");
        remember_pending(&path, "ABCD23");
        assert_eq!(load_pending(&path), vec!["ABCD23".to_string(), "WXYZ45".to_string()], "codes persist across a restart");
        let left = flush_pending_with(&path, |code| {
            if code == "ABCD23" { Err(Fail::server("offline")) } else { Ok(()) }
        });
        assert_eq!(left, 1);
        assert_eq!(load_pending(&path), vec!["ABCD23".to_string()], "the failed delete stays pending");
        let left = flush_pending_with(&path, |code| {
            assert_eq!(code, "ABCD23");
            Err(Fail::not_found("That room has ended"))
        });
        assert_eq!(left, 0, "a room the server already forgot is reconciled");
        assert!(load_pending(&path).is_empty());
        assert!(!path.exists(), "nothing is left on disk once cleanup is done");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn seed_pace(h: &Arc<Node>) {
        let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Me::Host(hs) = &mut s.me {
            hs.share.sent(8_000_000, Duration::from_secs(1), Instant::now());
        }
    }

    fn temp_media(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jasktv-room-media-{}-{}", std::process::id(), jasktv_engine::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn own_media(id: &str) -> Value {
        json!({ "kind": "movie", "ids": [["key", format!("own:{id}")]], "title": "Film", "runtimeMs": 600_000 })
    }

    fn live_media(key: &str) -> Value {
        json!({ "kind": "live", "ids": [["key", key]], "title": "Game", "runtimeMs": 0, "channel": "101" })
    }

    fn guest_ask(g: &Arc<Node>, range: Option<MediaRange>) -> Result<MediaAsk, String> {
        let snap = g.snapshot();
        let share = &snap["view"]["sharing"];
        let ticket = share["ticket"].as_str().filter(|_| share["on"] == true).ok_or("no ticket")?.to_string();
        let item = share["item"].as_str().ok_or("no item")?.to_string();
        let generation = share["generation"].as_u64().ok_or("no generation")?;
        Ok(MediaAsk { ticket, item, generation, range })
    }

    fn guest_conn(g: &Arc<Node>) -> Connection {
        let s = g.shared.lock().unwrap_or_else(|e| e.into_inner());
        match &s.me { Me::Guest(gs) => gs.conn.clone().expect("guest connection"), _ => panic!("expected guest") }
    }

    fn fetch_ask(g: &Arc<Node>, ask: MediaAsk, stop_after: Option<usize>) -> (MediaHead, Vec<u8>) {
        let conn = guest_conn(g);
        g.net.run(async move {
            match open_guest_media(conn, &ask).await {
                Ok((head, mut recv)) => {
                    let mut out = Vec::new();
                    let mut buf = vec![0u8; 64 << 10];
                    loop {
                        if let Some(limit) = stop_after {
                            if out.len() >= limit { break; }
                        }
                        match recv.read(&mut buf).await {
                            Ok(None | Some(0)) => break,
                            Ok(Some(n)) => out.extend_from_slice(&buf[..n]),
                            Err(_) => break,
                        }
                    }
                    (head, out)
                }
                Err(e) => (MediaHead::refused(0, &e), Vec::new()),
            }
        })
    }

    fn fetch(g: &Arc<Node>, range: Option<MediaRange>) -> (MediaHead, Vec<u8>) {
        let ask = guest_ask(g, range).expect("guest has a ready ticket");
        fetch_ask(g, ask, None)
    }

    fn sharing_on_file(h: &Arc<Node>, g: &Arc<Node>, path: &PathBuf) {
        h.set_sharing_source("video", crate::rooms::share::Source::File(path.clone())).unwrap();
        seed_pace(h);
        wait_for(g, "guest sees the ticket", |s| s["view"]["sharing"]["on"] == true && s["view"]["sharing"]["ticket"].is_string());
    }

    #[test]
    fn a_file_of_8_mb_arrives_whole_and_right_at_the_guest() {
        let data: Vec<u8> = (0..(8 << 20)).map(|i| (i * 31 % 251) as u8).collect();
        let path = temp_media("film.mkv", &data);
        let h = host();
        let g = guest("g-media-1", "Ada");
        joined(&h, &g, "ask-m1", "Ada");
        h.play(&json!({ "media": own_media("f1"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "guest sees the film", |s| s["view"]["playback"]["media"]["title"] == "Film");
        sharing_on_file(&h, &g, &path);
        let (head, got) = fetch(&g, None);
        assert_eq!((head.status, head.length, head.content_type.as_str()), (200, Some(data.len() as u64), "video/x-matroska"));
        assert_eq!(got.len(), data.len());
        assert!(got == data, "every byte matches the host's file");
        g.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_range_returns_only_those_bytes_with_the_whole_length() {
        let data: Vec<u8> = (0..2_000_000u32).map(|i| (i % 253) as u8).collect();
        let path = temp_media("film.mkv", &data);
        let h = host();
        let g = guest("g-media-2", "Bea");
        joined(&h, &g, "ask-m2", "Bea");
        h.play(&json!({ "media": own_media("f2"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "guest sees the film", |s| s["view"]["playback"]["media"]["title"] == "Film");
        sharing_on_file(&h, &g, &path);
        let (head, got) = fetch(&g, Some(MediaRange { from: 1_000_000, to: Some(1_000_999) }));
        assert_eq!((head.status, head.length, head.from, head.to), (206, Some(data.len() as u64), 1_000_000, 1_000_999));
        assert_eq!(got, &data[1_000_000..=1_000_999]);
        let (outside, none) = fetch(&g, Some(MediaRange { from: 9_000_000, to: None }));
        assert_eq!(outside.status, 416);
        assert!(none.is_empty());
        g.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn two_guests_both_receive_the_hosts_file() {
        let data: Vec<u8> = (0..(1 << 20)).map(|i| (i * 7 % 239) as u8).collect();
        let path = temp_media("film.mkv", &data);
        let h = host();
        let a = guest("g-media-a", "Ada");
        let b = guest("g-media-b", "Bob");
        joined(&h, &a, "ask-ma", "Ada");
        joined(&h, &b, "ask-mb", "Bob");
        h.play(&json!({ "media": own_media("f3"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&a, "first guest sees the film", |s| s["view"]["playback"]["media"]["title"] == "Film");
        wait_for(&b, "second guest sees the film", |s| s["view"]["playback"]["media"]["title"] == "Film");
        sharing_on_file(&h, &a, &path);
        wait_for(&b, "second guest sees the ticket", |s| s["view"]["sharing"]["ticket"].is_string());
        let (ga, gb) = (a.clone(), b.clone());
        let (ta, tb) = (std::thread::spawn(move || fetch(&ga, None)), std::thread::spawn(move || fetch(&gb, None)));
        let ((ha, ba), (hb, bb)) = (ta.join().unwrap(), tb.join().unwrap());
        assert_eq!((ha.status, hb.status), (200, 200));
        assert!(ba == data && bb == data, "both guests receive the whole file");
        a.shutdown_for_test();
        b.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_paused_guest_is_not_a_stalled_stream() {
        let data: Vec<u8> = (0..(4 << 20)).map(|i| (i * 13 % 251) as u8).collect();
        let path = temp_media("film.mkv", &data);
        let h = host();
        let g = guest("g-media-3", "Cy");
        joined(&h, &g, "ask-m3", "Cy");
        h.play(&json!({ "media": own_media("f4"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "guest sees the film", |s| s["view"]["playback"]["media"]["title"] == "Film");
        sharing_on_file(&h, &g, &path);
        let (head, first) = fetch(&g, Some(MediaRange { from: 0, to: Some(65535) }));
        assert_eq!((head.status, first.len()), (206, 65536));
        // Stop reading a whole stream longer than away's test stall while the host waits on flow control.
        let conn = guest_conn(&g);
        let ask = guest_ask(&g, None).unwrap();
        let (head_tx, head_rx) = std::sync::mpsc::channel();
        let g2 = g.clone();
        let paused = std::thread::spawn(move || {
            // Open the stream and tell the test the head arrived, then stop reading while the host fills the window.
            let gate = Arc::new((Mutex::new(false), Condvar::new()));
            let gate2 = gate.clone();
            let j = std::thread::spawn(move || g2.net.run(async move {
                let Ok((head, mut recv)) = open_guest_media(conn, &ask).await else { return (MediaHead::default(), Vec::new()); };
                let _ = head_tx.send(head.clone());
                {
                    let (lock, cv) = &*gate2;
                    let mut on = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while !*on { on = cv.wait(on).unwrap_or_else(|e| e.into_inner()); }
                }
                let mut out = Vec::new();
                let mut buf = vec![0u8; 64 << 10];
                loop {
                    match recv.read(&mut buf).await {
                        Ok(Some(n)) => out.extend_from_slice(&buf[..n]),
                        Ok(None | Some(0)) => break,
                        Err(_) => break,
                    }
                }
                (head, out)
            }));
            (gate, j)
        });
        let (gate, j) = paused.join().unwrap();
        let head = head_rx.recv_timeout(Duration::from_secs(4)).expect("paused stream head");
        assert_eq!(head.status, 200);
        wait_for(&h, "the host sees the paused guest still being sent to", |s| s["share"]["watching"].as_u64() == Some(1));
        std::thread::sleep(Duration::from_millis(700));
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        let (_, got) = j.join().unwrap();
        assert!(got == data, "a paused player waiting past the stall limit still gets the whole file");
        g.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn turning_sharing_off_ends_a_running_stream_at_once() {
        let data: Vec<u8> = (0..(8 << 20)).map(|i| (i * 17 % 251) as u8).collect();
        let path = temp_media("film.mkv", &data);
        let h = host();
        let g = guest("g-media-4", "Dee");
        joined(&h, &g, "ask-m4", "Dee");
        h.play(&json!({ "media": own_media("f5"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "guest sees the film", |s| s["view"]["playback"]["media"]["title"] == "Film");
        sharing_on_file(&h, &g, &path);
        let conn = guest_conn(&g);
        let ask = guest_ask(&g, None).unwrap();
        let started = std::sync::Arc::new((Mutex::new(false), Condvar::new()));
        let release = std::sync::Arc::new((Mutex::new(false), Condvar::new()));
        let (s2, r2) = (started.clone(), release.clone());
        let g2 = g.clone();
        let reader = std::thread::spawn(move || {
            g2.net.run(async move {
                let Ok((head, mut recv)) = open_guest_media(conn, &ask).await else { return (0, Vec::new()); };
                {
                    let (lock, cv) = &*s2;
                    *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
                    cv.notify_all();
                }
                {
                    let (lock, cv) = &*r2;
                    let mut on = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while !*on { on = cv.wait(on).unwrap_or_else(|e| e.into_inner()); }
                }
                let mut out: Vec<u8> = Vec::new();
                let _ = tokio::time::timeout(Duration::from_secs(3), async { while let Ok(Some(c)) = recv.read_chunk(64 << 10).await { out.extend_from_slice(&c); } }).await;
                (head.status, out)
            })
        });
        {
            let (lock, cv) = &*started;
            let mut on = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*on { on = cv.wait(on).unwrap_or_else(|e| e.into_inner()); }
        }
        h.set_sharing(false, 0, true).unwrap();
        {
            let (lock, cv) = &*release;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        let (status, got) = reader.join().unwrap();
        assert_eq!(status, 200);
        assert!(got.len() < data.len(), "the stream ended early: got {} bytes", got.len());
        wait_for(&h, "host has no guest counted", |s| s["share"]["watching"].as_u64() == Some(0));
        g.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_ticket_of_another_room_an_old_generation_and_a_removed_member_get_nothing() {
        let data = vec![42u8; 512 << 10];
        let path = temp_media("film.mkv", &data);
        let h = host();
        let g = guest("g-media-5", "Eve");
        joined(&h, &g, "ask-m5", "Eve");
        h.play(&json!({ "media": own_media("f6"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "guest sees the film", |s| s["view"]["playback"]["media"]["title"] == "Film");
        sharing_on_file(&h, &g, &path);
        let ask = guest_ask(&g, None).unwrap();
        let mut wrong_room = ask.clone();
        wrong_room.ticket = jasktv_engine::random_hex(24);
        let (head, got) = fetch_ask(&g, wrong_room, None);
        assert_eq!((head.status, got.len()), (403, 0), "a ticket from nowhere else opens nothing");
        let mut old = ask.clone();
        old.generation += 1;
        let (head, got) = fetch_ask(&g, old, None);
        assert_eq!((head.status, got.len()), (403, 0), "an old generation opens nothing");
        let id = seat(&h, "Eve").unwrap()["id"].as_str().unwrap().to_string();
        {
            let now = h.now();
            let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(hs) = &mut s.me else { panic!("expected host") };
            hs.room.lost(&id, now);
            hs.room.tick(now.saturating_add(60_001));
            hs.share.left(&id);
        }
        let (head, got) = fetch_ask(&g, ask.clone(), None);
        assert_eq!((head.status, got.len()), (403, 0), "a removed member opens nothing");
        g.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(&path);
    }

    struct LiveFeed {
        chunks: std::collections::VecDeque<Vec<u8>>,
        eof: bool,
    }
    struct LiveReader {
        shared: Arc<(Mutex<LiveFeed>, Condvar)>,
    }
    impl Read for LiveReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(mut chunk) = st.chunks.pop_front() {
                    let n = chunk.len().min(buf.len());
                    buf[..n].copy_from_slice(&chunk[..n]);
                    if n < chunk.len() { st.chunks.push_front(chunk[n..].to_vec()); }
                    return Ok(n);
                }
                if st.eof { return Ok(0); }
                // A channel that says nothing for as long as READ_LIMIT is closed, and here that is less than a second guest may
                // take to join: this one is quiet, not dead.
                let (back, late) = cv.wait_timeout(st, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner());
                if late.timed_out() { return Err(io::ErrorKind::Interrupted.into()); }
                st = back;
            }
        }
    }

    #[test]
    fn a_live_items_bytes_come_from_one_pull_only() {
        let feed = Arc::new((Mutex::new(LiveFeed { chunks: Default::default(), eof: false }), Condvar::new()));
        let pulls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = host();
        {
            let feed = feed.clone();
            let pulls = pulls.clone();
            *h.live_source.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
                pulls.fetch_add(1, Ordering::SeqCst);
                Ok(crate::rooms::share::Upstream::new(LiveReader { shared: feed.clone() }, crate::rooms::share::Cancel::new(|| {})))
            }));
        }
        let a = guest("g-live-a", "Ada");
        let b = guest("g-live-b", "Bob");
        joined(&h, &a, "ask-la", "Ada");
        joined(&h, &b, "ask-lb", "Bob");
        h.play(&json!({ "media": live_media("live|u|101"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&a, "first guest sees live", |s| s["view"]["playback"]["media"]["kind"] == "live");
        wait_for(&b, "second guest sees live", |s| s["view"]["playback"]["media"]["kind"] == "live");
        h.set_sharing_source("live", crate::rooms::share::Source::Live("live|u|101".into())).unwrap();
        seed_pace(&h);
        wait_for(&a, "first guest has live ticket", |s| s["view"]["sharing"]["ticket"].is_string());
        wait_for(&b, "second guest has live ticket", |s| s["view"]["sharing"]["ticket"].is_string());
        let (ca, cb) = (guest_conn(&a), guest_conn(&b));
        let (aa, ab) = (guest_ask(&a, None).unwrap(), guest_ask(&b, None).unwrap());
        let (tx_a, rx_a) = std::sync::mpsc::channel();
        let (tx_b, rx_b) = std::sync::mpsc::channel();
        let (head_tx, head_rx) = std::sync::mpsc::channel();
        let hand = |conn: Connection, net: Arc<Net>, ask: MediaAsk, tx: std::sync::mpsc::Sender<(MediaHead, Vec<u8>)>,
                    head_tx: std::sync::mpsc::Sender<u16>| {
            std::thread::spawn(move || {
                let got = net.run(async move {
                    match open_guest_media(conn, &ask).await {
                        Ok((head, mut recv)) => {
                            let _ = head_tx.send(head.status);
                            let mut out = Vec::new();
                            while let Ok(Some(c)) = recv.read_chunk(64 << 10).await { out.extend_from_slice(&c); }
                            (head, out)
                        }
                        Err(e) => (MediaHead::refused(0, &e), Vec::new()),
                    }
                });
                let _ = tx.send(got);
            })
        };
        let ta = hand(ca, a.net.clone(), aa, tx_a, head_tx.clone());
        let tb = hand(cb, b.net.clone(), ab, tx_b, head_tx.clone());
        // Both heads arrive after the host has subscribed each guest to the pull; then push one chunk and close.
        for guest in ["first", "second"] {
            assert_eq!(head_rx.recv_timeout(Duration::from_secs(4)).expect("live stream head answered"), 200, "{guest} guest head");
        }
        {
            let (lock, cv) = &*feed;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.chunks.push_back(b"live-bytes".to_vec());
            st.eof = true;
            cv.notify_all();
        }
        let (head_a, bytes_a) = rx_a.recv_timeout(Duration::from_secs(5)).expect("first live stream answered");
        let (head_b, bytes_b) = rx_b.recv_timeout(Duration::from_secs(5)).expect("second live stream answered");
        assert_eq!((head_a.status, head_b.status), (200, 200));
        assert_eq!(bytes_a, b"live-bytes");
        assert_eq!(bytes_b, b"live-bytes");
        assert_eq!(pulls.load(Ordering::SeqCst), 1, "two guests, one provider pull");
        let _ = ta.join();
        let _ = tb.join();
        a.shutdown_for_test();
        b.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn another_episode_or_another_copy_ends_sharing_through_play_and_jump() {
        fn episode(n: i32, runtime_ms: i64) -> Value {
            json!({ "kind": "episode", "ids": [["tmdb", "9"]], "title": "Show", "season": 1, "episode": n,
                "runtimeMs": runtime_ms, "channel": "channel-1" })
        }
        fn share_now(h: &Arc<Node>) -> String {
            let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(host) = &mut s.me else { panic!("expected host") };
            let item = share_item(host.room.view().playback.media.as_ref()).expect("an item is playing");
            let generation = host.room.media_generation();
            host.share.enable(&item, "video", generation)
        }
        let h = host();
        h.play(&json!({ "media": episode(1, 600_000), "playing": true, "atMs": 0 })).unwrap();
        let first_token = share_now(&h);
        assert!(h.snapshot()["share"]["on"] == true);
        h.play(&json!({ "media": episode(2, 600_000), "playing": true, "atMs": 0 })).unwrap();
        let snap = h.snapshot();
        assert_eq!(snap["view"]["sharing"]["on"], false, "the room reports sharing off");
        assert_eq!(snap["share"]["on"], false, "another episode of the same show ends sharing");
        assert_ne!(snap["share"]["ticket"].as_str(), Some(first_token.as_str()));
        assert!(snap["share"]["ticket"].is_null(), "its ticket is gone");

        // The jump route may replace the media too: it must end sharing and the old ticket just as play does.
        let _ = share_now(&h);
        h.jump(&json!({ "atMs": 0, "media": episode(1, 600_000) })).unwrap();
        let snap = h.snapshot();
        assert_eq!(snap["view"]["sharing"]["on"], false);
        assert_eq!(snap["share"]["on"], false, "a jump to another episode ends the old ticket");
        assert!(snap["share"]["ticket"].is_null());

        // A different copy of the very same id is a new playback generation and ends the ticket too.
        h.play(&json!({ "media": episode(1, 600_000), "playing": true, "atMs": 0 })).unwrap();
        let _ = share_now(&h);
        h.play(&json!({ "media": episode(1, 600_500), "playing": true, "atMs": 0 })).unwrap();
        let snap = h.snapshot();
        assert_eq!(snap["share"]["on"], false, "a new copy of the same item ends sharing");
        assert!(snap["share"]["ticket"].is_null());
        h.shutdown_for_test();
    }

    #[test]
    fn a_resume_kept_after_a_lost_hello_rejoins_the_seat_the_host_admitted() {
        let h = host();
        let g = guest("g0000201", "Ada");
        let hello = knock(&h, &g, "ask-lost-hello", "Ada");
        let reply = reply_frame(&h, "ask-lost-hello");
        let hv: Value = serde_json::from_str(&hello).unwrap();
        let rv: Value = serde_json::from_str(&reply).unwrap();
        let fresh = json!({ "guest": hv["secret"], "reply": rv["secret"], "id": hv["id"] });
        let id = hv["id"].as_str().unwrap().to_string();
        let raw = Net::start(RelayMode::Disabled, false).unwrap();
        let addr = h.net.addr();
        let raw_end = raw.end.clone();
        let got = raw.run(async move {
            let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(4), raw_end.connect(addr.clone(), ALPN)).await else { return None; };
            let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(Duration::from_secs(4), conn.open_bi()).await else { return None; };
            let auth_bytes = frame_bytes(&fresh);
            write_frame(&mut send, &auth_bytes).await.ok()?;
            let ack_bytes = match tokio::time::timeout(Duration::from_secs(4), read_frame(&mut recv, HELLO_MOST)).await {
                Ok(Ok(Some(b))) => b,
                _ => return None,
            };
            let ack: Ack = serde_json::from_slice(&ack_bytes).ok()?;
            if !ack.ok { return None; }
            // Stay silent instead of saying Hello; the host must close this connection at its deadline.
            let closed = matches!(tokio::time::timeout(Duration::from_secs(4), read_frame(&mut recv, MOST)).await, Ok(_));
            let Ok(Ok(conn2)) = tokio::time::timeout(Duration::from_secs(4), raw_end.connect(addr, ALPN)).await else { return None; };
            let Ok(Ok((mut send2, mut recv2))) = tokio::time::timeout(Duration::from_secs(4), conn2.open_bi()).await else { return None; };
            let resume = json!({ "guest": "", "reply": "", "id": id, "resume": ack.resume });
            let bytes = frame_bytes(&resume);
            if !matches!(tokio::time::timeout(Duration::from_secs(4), write_frame(&mut send2, &bytes)).await, Ok(Ok(()))) { return None; }
            let ack2_bytes = match tokio::time::timeout(Duration::from_secs(4), read_frame(&mut recv2, HELLO_MOST)).await {
                Ok(Ok(Some(b))) => b,
                _ => return None,
            };
            let ack2: Ack = serde_json::from_slice(&ack2_bytes).ok()?;
            let _ = conn2.close(0u8.into(), b"test");
            Some((closed, ack2.ok))
        });
        raw.stop_join();
        let (closed, resumed) = got.expect("the raw connections answered");
        assert!(closed, "a connection that never says Hello is still closed at its deadline");
        assert!(resumed, "the host still honours the resume credential it gave before the Hello was lost");
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn a_resume_with_no_answer_keeps_the_hosts_credential_for_another_try() {
        use std::sync::atomic::AtomicUsize;
        let fake = Net::start(RelayMode::Disabled, false).unwrap();
        let addr = fake.end.addr();
        let tries = Arc::new(AtomicUsize::new(0));
        let count = tries.clone();
        let fake_end = fake.end.clone();
        fake.handle.spawn(async move {
            for _ in 0..2 {
                let Some(incoming) = fake_end.accept().await else { break; };
                let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(2), async { incoming.await }).await else { break; };
                let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(Duration::from_secs(2), conn.accept_bi()).await else { break; };
                let Ok(Ok(Some(bytes))) = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut recv, HELLO_MOST)).await else { break; };
                let Ok(auth) = serde_json::from_slice::<Auth>(&bytes) else { break; };
                if auth.resume.as_deref() != Some("resume-token-for-fake") { break; }
                let n = count.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let _ = conn.close(1u8.into(), b"drop");
                    continue;
                }
                let yes = frame_bytes(&Ack { ok: true, seat: "g-seat".into(), resume: "r-new".into() });
                if !matches!(tokio::time::timeout(Duration::from_secs(2), write_frame(&mut send, &yes)).await, Ok(Ok(()))) { break; }
                let hello = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut recv, MOST)).await;
                if !matches!(hello, Ok(Ok(Some(_)))) { break; }
                let view = frame_bytes(&Down::View(view_with_playback()));
                if !matches!(tokio::time::timeout(Duration::from_secs(2), write_frame(&mut send, &view)).await, Ok(Ok(()))) { break; }
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
        let g = guest("g0000202", "Cy");
        {
            let mut s = g.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(gs) = &mut s.me else { panic!("expected guest") };
            gs.status = GuestStatus::Reconnecting;
            gs.resume = Some("resume-token-for-fake".into());
            gs.host_addr = Some(addr);
        }
        g.begin_rejoin();
        wait_for(&g, "the guest retries its resume and joins", |s| s["state"] == "joined");
        assert_eq!(tries.load(Ordering::SeqCst), 2, "the first resume died before an answer; the second still presented the credential");
        g.shutdown_for_test();
        fake.stop_join();
    }

    #[test]
    fn a_wake_before_the_resume_task_finishes_still_retries_at_once() {
        use std::sync::atomic::AtomicUsize;
        let fake = Net::start(RelayMode::Disabled, false).unwrap();
        let addr = fake.end.addr();
        let tries = Arc::new(AtomicUsize::new(0));
        let count = tries.clone();
        let fake_end = fake.end.clone();
        fake.handle.spawn(async move {
            for _ in 0..2 {
                let Some(incoming) = fake_end.accept().await else { break; };
                let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(2), async { incoming.await }).await else { break; };
                let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(Duration::from_secs(2), conn.accept_bi()).await else { break; };
                let Ok(Ok(Some(bytes))) = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut recv, HELLO_MOST)).await else { break; };
                let Ok(auth) = serde_json::from_slice::<Auth>(&bytes) else { break; };
                if auth.resume.as_deref() != Some("resume-token-for-wake") { break; }
                let n = count.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let _ = conn.close(1u8.into(), b"drop");
                    continue;
                }
                let yes = frame_bytes(&Ack { ok: true, seat: "g-seat".into(), resume: "r-new".into() });
                if !matches!(tokio::time::timeout(Duration::from_secs(2), write_frame(&mut send, &yes)).await, Ok(Ok(()))) { break; }
                let hello = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut recv, MOST)).await;
                if !matches!(hello, Ok(Ok(Some(_)))) { break; }
                let view = frame_bytes(&Down::View(view_with_playback()));
                if !matches!(tokio::time::timeout(Duration::from_secs(2), write_frame(&mut send, &view)).await, Ok(Ok(()))) { break; }
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
        let g = guest("g0000203", "Dee");
        let woke = Arc::new(AtomicBool::new(false));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        {
            let woke = woke.clone();
            let release = release.clone();
            g.set_dial_wake_hook(Some(Arc::new(move || {
                woke.store(true, Ordering::SeqCst);
                let (lock, cv) = &*release;
                let mut go = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*go { go = cv.wait(go).unwrap_or_else(|e| e.into_inner()); }
            }) as Arc<dyn Fn() + Send + Sync>));
        }
        {
            let mut s = g.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(gs) = &mut s.me else { panic!("expected guest") };
            gs.status = GuestStatus::Reconnecting;
            gs.resume = Some("resume-token-for-wake".into());
            gs.host_addr = Some(addr);
        }
        g.begin_rejoin();
        // Hold the first attempt unfinished after its wake until the rejoin thread has taken its done branch.
        // Without the done flag that branch is never reached: the thread parks until the deadline with no later wake.
        let setup = Instant::now() + Duration::from_secs(2);
        while !(woke.load(Ordering::SeqCst) && g.rejoin_done_seen.load(Ordering::SeqCst)) {
            if Instant::now() >= setup {
                let (lock, cv) = &*release;
                *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
                cv.notify_all();
                g.leave_guest();
                g.shutdown_for_test();
                fake.stop_join();
                panic!("the first attempt never let the rejoin thread see it done");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        {
            let (lock, cv) = &*release;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            if g.snapshot()["state"] == "joined" { break; }
            if Instant::now() >= until {
                let state = g.snapshot()["state"].clone();
                g.leave_guest();
                g.shutdown_for_test();
                fake.stop_join();
                panic!("the retry waited for the deadline after the task's wake instead of retrying; state {state}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(tries.load(Ordering::SeqCst), 2, "the retry presented the credential after the first attempt closed");
        g.leave_guest();
        g.shutdown_for_test();
        fake.stop_join();
    }

    fn fetch_until(g: &Arc<Node>, ask: MediaAsk) -> (MediaHead, Vec<u8>, bool) {
        let conn = guest_conn(g);
        g.net.run(async move {
            match open_guest_media(conn, &ask).await {
                Ok((head, mut recv)) => {
                    let expected = match (head.status, head.length) {
                        (200, Some(len)) => len,
                        (206, Some(_)) => head.to.saturating_sub(head.from).saturating_add(1),
                        _ => 0,
                    };
                    let mut out = Vec::new();
                    let mut buf = vec![0u8; 64 << 10];
                    loop {
                        match recv.read(&mut buf).await {
                            Ok(None | Some(0)) => { let cut = head.length.is_some() && out.len() as u64 != expected; return (head, out, cut) },
                            Ok(Some(n)) => out.extend_from_slice(&buf[..n]),
                            Err(_) => return (head, out, true),
                        }
                    }
                }
                Err(e) => (MediaHead::refused(0, &e), Vec::new(), true),
            }
        })
    }

    /// A host that is busy and answers late is not a silent host: the guest keeps its connection and its seat.
    #[test]
    fn a_late_host_does_not_lose_a_joined_guest() {
        let h = host();
        let g = guest("g0000108", "Ada");
        joined(&h, &g, "ask-late", "Ada");
        {
            let _held = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            std::thread::sleep(Duration::from_millis(2000));
        }
        wait_for(&h, "host still has the guest here", |s| {
            s["view"]["members"].as_array().is_some_and(|m| m.len() == 2 && m.iter().any(|x| x["name"] == "Ada" && x["here"] == true))
        });
        wait_for(&g, "guest is still joined", |s| s["state"] == "joined");
        assert_eq!(h.resumed.load(Ordering::SeqCst), 0, "the guest kept its connection instead of rejoining");
        g.chat("still here").unwrap();
        wait_for(&h, "host hears chat after the late wake-up", |s| {
            s["chat"].as_array().is_some_and(|c| c.last().is_some_and(|m| m["text"] == "still here"))
        });
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    /// Turning sharing on again for the same item and source is not turning it off: a stream under way goes on.
    #[test]
    fn saying_sharing_is_on_again_keeps_a_running_stream() {
        let feed = Arc::new((Mutex::new(LiveFeed { chunks: Default::default(), eof: false }), Condvar::new()));
        let h = host();
        {
            let feed = feed.clone();
            *h.live_source.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
                Ok(crate::rooms::share::Upstream::new(LiveReader { shared: feed.clone() }, crate::rooms::share::Cancel::new(|| {})))
            }));
        }
        let g = guest("g-media-again", "Ada");
        joined(&h, &g, "ask-again", "Ada");
        h.play(&json!({ "media": live_media("live|u|222"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "guest sees live", |s| s["view"]["playback"]["media"]["kind"] == "live");
        h.set_sharing(true, 8_000_000, true).unwrap();
        wait_for(&g, "guest sees the live ticket", |s| s["view"]["sharing"]["on"] == true && s["view"]["sharing"]["ticket"].is_string());
        let conn = guest_conn(&g);
        let ask = guest_ask(&g, None).unwrap();
        let (seen_tx, seen_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<(u16, Vec<u8>)>();
        let g2 = g.clone();
        let reader = std::thread::spawn(move || {
            let got = g2.net.run(async move {
                match open_guest_media(conn, &ask).await {
                    Ok((head, mut recv)) => {
                        let mut out = Vec::new();
                        while let Ok(Some(c)) = recv.read_chunk(64 << 10).await {
                            let bytes = c.to_vec();
                            let _ = seen_tx.send(bytes.clone());
                            out.extend_from_slice(&bytes);
                        }
                        (head.status, out)
                    }
                    Err(_) => (0, Vec::new()),
                }
            });
            let _ = done_tx.send(got);
        });
        {
            let (lock, cv) = &*feed;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.chunks.push_back(b"first".to_vec());
            cv.notify_all();
        }
        assert_eq!(seen_rx.recv_timeout(Duration::from_secs(4)).expect("first chunk arrived"), b"first");
        // The production sharing switch said on again keeps the running pull and ticket.
        h.set_sharing(true, 8_000_000, true).unwrap();
        {
            let (lock, cv) = &*feed;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.chunks.push_back(b"second".to_vec());
            st.eof = true;
            cv.notify_all();
        }
        assert_eq!(seen_rx.recv_timeout(Duration::from_secs(4)).expect("second chunk arrived after sharing was said on again"), b"second");
        let (status, got) = done_rx.recv_timeout(Duration::from_secs(5)).expect("stream finished");
        assert_eq!(status, 200);
        assert_eq!(got, b"firstsecond");
        let _ = reader.join();
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    /// A host read that fails in the middle ends the stream short of its declared length instead of delivering it as
    /// a proper whole, and the guest can ask again from the byte it already had and receive the rest.
    #[test]
    fn a_reader_that_fails_in_the_middle_breaks_the_stream_and_a_later_ask_gets_the_rest() {
        let data: Vec<u8> = (0..(3 << 20)).map(|i| (i * 29 % 251) as u8).collect();
        let path = temp_media("film.mkv", &data);
        let h = host();
        let g = guest("g-media-fail", "Ada");
        joined(&h, &g, "ask-fail", "Ada");
        h.play(&json!({ "media": own_media("f-fail"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "guest sees the film", |s| s["view"]["playback"]["media"]["title"] == "Film");
        sharing_on_file(&h, &g, &path);
        h.fail_read_after(&path, 1 << 20);
        let ask = guest_ask(&g, None).unwrap();
        let (head, first, broke) = fetch_until(&g, ask.clone());
        assert_eq!((head.status, head.length), (200, Some(data.len() as u64)));
        assert!(broke, "a read failure ends the stream short of its declared length; got {} bytes", first.len());
        assert!(first.len() <= (1 << 20) && first.len() < data.len(), "at most the bytes before the failure arrived: {}", first.len());
        assert_eq!(first[..], data[..first.len()]);
        let rest_ask = MediaAsk { range: Some(MediaRange { from: first.len() as u64, to: None }), ..ask };
        let (head2, rest, broke2) = fetch_until(&g, rest_ask);
        assert_eq!((head2.status, head2.from, head2.to), (206, first.len() as u64, data.len() as u64 - 1));
        assert!(!broke2, "asking again from the byte it had delivers the rest cleanly");
        assert_eq!(rest, &data[first.len()..]);
        g.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(&path);
    }

    /// The guest's own media forwarding asks once more from the byte it had after a break, a few times, so the player
    /// sees one whole response.
    #[test]
    fn the_guest_asks_again_from_the_byte_it_had_after_a_break() {
        let data: Vec<u8> = (0..(3 << 20)).map(|i| (i * 41 % 251) as u8).collect();
        let path = temp_media("film.mkv", &data);
        let h = host();
        let g = guest("g-media-feed", "Ada");
        joined(&h, &g, "ask-feed", "Ada");
        h.play(&json!({ "media": own_media("f-feed"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "guest sees the film", |s| s["view"]["playback"]["media"]["title"] == "Film");
        sharing_on_file(&h, &g, &path);
        h.fail_read_after(&path, 1 << 20);
        let conn = guest_conn(&g);
        let ask = guest_ask(&g, None).unwrap();
        let g2 = g.clone();
        let (head, got, broke) = g.net.run(async move {
            let Ok((head, recv)) = open_guest_media(conn, &ask).await else { return (MediaHead::default(), Vec::new(), true); };
            let (tx, mut rx) = tokio::sync::mpsc::channel(4);
            let feed = tokio::spawn(feed_guest_media(g2, ask, head.clone(), recv, tx));
            let mut out = Vec::new();
            let mut broke = false;
            while let Some(item) = rx.recv().await {
                match item {
                    Ok(chunk) => out.extend_from_slice(&chunk),
                    Err(_) => { broke = true; break; }
                }
            }
            let _ = feed.await;
            (head, out, broke)
        });
        assert_eq!(head.status, 200);
        assert!(!broke, "the guest covered the break by asking again");
        assert!(got == data, "the whole film arrived: got {} of {}", got.len(), data.len());
        g.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(&path);
    }

    /// Credit for a guest's own late wakes must only apply to pings sent before that lateness, never shrink the
    /// heartbeat of pings sent later in a long film.
    #[test]
    fn a_late_wake_does_not_let_a_new_ping_outlive_the_heartbeat() {
        let pings = HashMap::from([(9u64, 200_000i64)]);
        let sent_credit = HashMap::from([(9u64, 150_000i64)]);
        let credit = 150_000i64;
        assert!(ping_overdue(&pings, &sent_credit, credit, 204_000, 4_000), "4 s of running time since this ping is overdue");
        assert!(!ping_overdue(&pings, &sent_credit, credit, 203_999, 4_000), "just under 4 s is not overdue");
    }

    /// A guest stalled longer than the heartbeat must not treat its own late wake and delayed pongs as a silent host,
    /// but after running normally again it must still notice a host that stays silent.
    #[test]
    fn a_guest_stalled_past_the_heartbeat_does_not_close_an_alive_connection() {
        let pings = HashMap::from([(1u64, 1_000i64)]);
        let sent_credit = HashMap::from([(1u64, 0i64)]);
        assert!(!ping_overdue(&pings, &sent_credit, 5_000, 6_000, 4_000), "a 5 s wake-up delay is not host silence");
        assert!(!ping_overdue(&pings, &sent_credit, 5_000, 9_000, 4_000), "3 s of running time is still within the deadline");
        assert!(ping_overdue(&pings, &sent_credit, 5_000, 10_001, 4_000), "4 s of running time since the ping is silence");
    }

    /// A guest whose own runtime stalls longer than the heartbeat keeps an alive connection: the host answers the
    /// old pings after the stall, and only a host that stays silent afterwards should trip the deadline.
    #[test]
    fn a_guest_stalled_past_the_heartbeat_keeps_an_alive_connection() {
        let fake = Net::start(RelayMode::Disabled, false).unwrap();
        let addr = fake.end.addr();
        let (ping_tx, ping_rx) = std::sync::mpsc::channel::<()>();
        let flags = Arc::new(Mutex::new((false, false)));
        let pending = Arc::new(Mutex::new(Vec::<u64>::new()));
        let flags2 = flags.clone();
        let pending2 = pending.clone();
        let fake_end = fake.end.clone();
        fake.handle.spawn(async move {
            if let Some(incoming) = fake_end.accept().await {
                if let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(2), async { incoming.await }).await {
                    if let Ok((mut send, mut recv)) = conn.accept_bi().await {
                        let _ = read_frame(&mut recv, HELLO_MOST).await;
                        let yes = frame_bytes(&Ack { ok: true, seat: "g-stalled".into(), resume: "r-stalled".into() });
                        if write_frame(&mut send, &yes).await.is_err() { return; }
                        let _ = read_frame(&mut recv, MOST).await;
                        let view = frame_bytes(&Down::View(view_with_playback()));
                        if write_frame(&mut send, &view).await.is_err() { return; }
                        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
                        let flags_w = flags2.clone();
                        let pending_w = pending2.clone();
                        let writer = tokio::spawn(async move {
                            let mut chat_sent = false;
                            loop {
                                let (send_chat, reply) = { let f = flags_w.lock().unwrap_or_else(|e| e.into_inner()); *f };
                                if send_chat && !chat_sent {
                                    chat_sent = true;
                                    let chat = frame_bytes(&Down::Chat { from: "host".into(), name: "Host".into(), text: "hold".into(), at: 0 });
                                    if write_frame(&mut send, &chat).await.is_err() { break; }
                                }
                                let pongs: Vec<u64> = if reply {
                                    pending_w.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect()
                                } else {
                                    Vec::new()
                                };
                                let mut gone = false;
                                for n in pongs {
                                    let pong = frame_bytes(&Down::Pong { n, host_ms: 0 });
                                    if write_frame(&mut send, &pong).await.is_err() { gone = true; break; }
                                }
                                if gone { break; }
                                tokio::select! {
                                    cmd = cmd_rx.recv() => match cmd {
                                        Some(bytes) => { if write_frame(&mut send, &bytes).await.is_err() { break; } }
                                        None => break,
                                    },
                                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                                }
                            }
                        });
                        loop {
                            match read_frame(&mut recv, MOST).await {
                                Ok(Some(b)) => {
                                    if let Ok(Up::Ping { n }) = serde_json::from_slice::<Up>(&b) {
                                        let _ = ping_tx.send(());
                                        let reply = { flags2.lock().unwrap_or_else(|e| e.into_inner()).1 };
                                        if reply {
                                            let pong = frame_bytes(&Down::Pong { n, host_ms: 0 });
                                            if cmd_tx.send(pong).await.is_err() { break; }
                                        } else {
                                            pending2.lock().unwrap_or_else(|e| e.into_inner()).push(n);
                                        }
                                    }
                                }
                                _ => break,
                            }
                        }
                        drop(cmd_tx);
                        let _ = writer.await;
                    }
                }
            }
        });
        let g = guest("g-test-stalled", "Ada");
        let g2 = g.clone();
        let addr2 = addr.clone();
        g.net.handle.spawn(async move { guest_dial(g2, addr2, "x".repeat(16), "y".repeat(16)).await; });
        wait_for(&g, "guest joined the fake host", |s| s["state"] == "joined");
        ping_rx.recv_timeout(Duration::from_secs(4)).expect("first ping reached the host");
        let held = g.shared.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut f = flags.lock().unwrap_or_else(|e| e.into_inner());
            f.0 = true;
        }
        // Hold the guest's runtime for longer than the heartbeat while the host leaves the pings unanswered.
        std::thread::sleep(Duration::from_millis(4500));
        drop(held);
        std::thread::sleep(Duration::from_millis(300));
        {
            let mut f = flags.lock().unwrap_or_else(|e| e.into_inner());
            f.1 = true;
        }
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(g.snapshot()["state"], "joined", "the guest's own late wake was not treated as host silence");
        g.leave_guest();
        g.shutdown_for_test();
        fake.stop_join();
    }

    #[test]
    fn a_room_needs_a_spare_stream_and_holds_it_until_the_reader_closes() {
        use crate::api::gate::{Player, GATE};
        let login = jasktv_engine::random_hex(24);
        let key = "live|u|17";
        let host = Player::Near(None);
        let taps = super::super::share::Taps::new();
        assert!(GATE.play_checked(&login, key, host.clone(), 1, false).is_some());
        let denied = live_pull(&taps, "a", key, &login, 1, || panic!("opened beside the host"));
        assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(GATE.playing_at(&login, &host));

        let feed = Arc::new((Mutex::new(LiveFeed { chunks: Default::default(), eof: false }), Condvar::new()));
        let reader = LiveReader { shared: feed.clone() };
        let first = live_pull(&taps, "a", key, &login, 2, || {
            assert!(GATE.play_checked(&login, key, host.clone(), 1, false).is_none(), "held before opening");
            Ok(super::super::share::Upstream::new(reader, super::super::share::Cancel::new(|| {})))
        }).unwrap();
        let second = live_pull(&taps, "b", key, &login, 2, || panic!("opened a second pull")).unwrap();
        GATE.heard(&login, key, true);
        taps.leave("a", key);
        assert!(GATE.play_checked(&login, key, host.clone(), 1, false).is_none(), "the room is not the host's pane");
        let (lock, wake) = &*feed;
        lock.lock().unwrap().chunks.push_back(vec![1]);
        wake.notify_all();
        assert_eq!(&*second.recv_timeout(Duration::from_secs(2)).unwrap().unwrap(), &[1]);
        taps.leave("b", key);
        assert!(GATE.play_checked(&login, key, host.clone(), 1, false).is_none(), "a pending close still counts");
        lock.lock().unwrap().eof = true;
        wake.notify_all();
        let deadline = Instant::now() + Duration::from_secs(3);
        while taps.pulling(key) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(GATE.play_checked(&login, key, host, 1, false).is_some());
        GATE.heard(&login, key, true);
        drop(first);
    }

    #[test]
    fn a_long_watch_can_resume_but_a_guest_who_says_goodbye_cannot() {
        let h = host();
        let g = guest("g-long-watch", "Ada");
        joined(&h, &g, "ask-long-watch", "Ada");
        let id = g.snapshot()["you"].as_str().unwrap().to_string();
        {
            let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(host) = &mut s.me else { panic!("expected host") };
            let r = host.resumes.values_mut().find(|r| r.seat == id).unwrap();
            r.at = Instant::now() - RESUME_FOR - Duration::from_secs(2);
        }
        // A different guest's knock also clears old credentials.
        let other = guest("g-other-watch", "Bea");
        knock(&h, &other, "ask-other-watch", "Bea");
        g.disconnect();
        wait_for(&h, "the old credential was accepted", |_| h.resumed.load(Ordering::SeqCst) == 1);
        wait_for(&g, "direct rejoin", |s| s["state"] == "joined" && s["you"] == id);
        g.set_join_hook(hook(|_, _| Err(Fail::not_found("The room has ended."))));
        g.send_up(Up::Bye).unwrap();
        wait_for(&h, "the host hears goodbye", |s| s["view"]["members"].as_array().unwrap().iter().any(|m| m["id"] == id && m["here"] == false));
        {
            let s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(host) = &s.me else { panic!("expected host") };
            assert!(host.resumes.values().all(|r| r.seat != id));
        }
        other.shutdown_for_test();
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    #[test]
    fn losing_a_seat_starts_the_resume_clock_and_expiring_it_revokes_the_credential() {
        let h = host();
        let g = guest("g-lost-seat", "Ada");
        joined(&h, &g, "ask-lost-seat", "Ada");
        g.set_join_hook(hook(|_, _| Err(Fail::not_found("The room has ended."))));
        {
            let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(host) = &mut s.me else { panic!("expected host") };
            host.resumes.values_mut().next().unwrap().at = Instant::now() - RESUME_FOR - Duration::from_secs(2);
        }
        g.disconnect();
        wait_for(&h, "the seat is away", |s| s["view"]["members"][1]["here"] == false);
        {
            let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(host) = &mut s.me else { panic!("expected host") };
            let r = host.resumes.values().next().unwrap();
            assert!(!r.active && r.valid());
            host.tick(h.now().saturating_add(70_000));
            assert!(host.resumes.is_empty());
        }
        g.shutdown_for_test();
        h.shutdown_for_test();
    }

    /// Read the first part before changing the host, leaving the break for the HTTP pump to handle.
    fn broken_film(h: &Arc<Node>, g: &Arc<Node>, path: &Path) -> (MediaAsk, MediaHead, RecvStream) {
        h.fail_read_after(path, 64 << 10);
        let query = guest_ask(g, None).unwrap().query();
        let (conn, ask) = guest_ask_now(g, &query, None).unwrap();
        g.net.run(async move {
            let (head, mut recv) = open_guest_media(conn, &ask).await.unwrap();
            assert_eq!(head.status, 200);
            let mut prefix = vec![0; 64 << 10];
            let mut at = 0;
            while at < prefix.len() {
                let n = recv.read(&mut prefix[at..]).await.unwrap().unwrap();
                assert!(n > 0);
                at += n;
            }
            assert!(prefix.iter().all(|b| *b == 1));
            (ask, head, recv)
        })
    }

    fn no_more_bytes(g: &Arc<Node>, broken: (MediaAsk, MediaHead, RecvStream)) {
        let (ask, head, recv) = broken;
        let node = g.clone();
        g.net.run(async move {
            let (tx, mut rx) = tokio::sync::mpsc::channel(4);
            let pump = tokio::spawn(feed_guest_media(node, ask, head, recv, tx));
            assert!(matches!(rx.recv().await, Some(Err(_))), "the old response must end with an error before any more bytes");
            pump.await.unwrap();
            assert!(rx.recv().await.is_none());
        });
    }

    #[test]
    fn a_broken_film_cannot_take_the_next_films_ticket_or_open_its_address() {
        let h = host();
        let g = guest("g-switch-film", "Ada");
        joined(&h, &g, "ask-switch-film", "Ada");
        let first = temp_media("first.mkv", &vec![1; 128 << 10]);
        let next = temp_media("next.mkv", &vec![2; 256 << 10]);
        h.play(&json!({ "media": own_media("first"), "playing": true, "atMs": 0 })).unwrap();
        sharing_on_file(&h, &g, &first);
        let broken = broken_film(&h, &g, &first);
        let old = broken.0.query();
        h.play(&json!({ "media": own_media("next"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "the old grant ends", |s| s["view"]["sharing"]["on"] == false);
        sharing_on_file(&h, &g, &next);
        let new = guest_ask(&g, None).unwrap().query();
        assert_ne!(old, new);
        assert!(matches!(guest_ask_now(&g, &old, None), Err((_, 409))));
        assert!(guest_ask_now(&g, &new, None).is_ok());
        no_more_bytes(&g, broken);
        g.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(first);
        let _ = std::fs::remove_file(next);
    }

    #[test]
    fn a_resumed_range_must_have_the_original_whole_length() {
        let h = host();
        let g = guest("g-longer-film", "Ada");
        joined(&h, &g, "ask-longer-film", "Ada");
        let path = temp_media("film.mkv", &vec![1; 128 << 10]);
        h.play(&json!({ "media": own_media("film"), "playing": true, "atMs": 0 })).unwrap();
        sharing_on_file(&h, &g, &path);
        let broken = broken_film(&h, &g, &path);
        assert_eq!(broken.1.length, Some(128 << 10));
        std::fs::write(&path, vec![2; 256 << 10]).unwrap();
        no_more_bytes(&g, broken);
        g.shutdown_for_test();
        h.shutdown_for_test();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_hls_channel_is_refused_before_sharing_and_before_it_is_opened() {
        let core = crate::api::live::test_core_with_playlists("room-hls", json!({
            "h": {"kind": "XTREAM", "url": "http://127.0.0.1:9", "username": "u", "password": "p", "enabled": true, "liveFormat": "HLS"},
            "t": {"kind": "XTREAM", "url": "http://127.0.0.1:9", "username": "u", "password": "p", "enabled": true, "liveFormat": "MPEG_TS"}
        }));
        let h = host();
        *h.test_core.lock().unwrap_or_else(|e| e.into_inner()) = Some(core);
        let g = guest("g-hls", "Ada");
        joined(&h, &g, "ask-hls", "Ada");
        h.play(&json!({ "media": live_media("live|h|7"), "playing": true, "atMs": 0 })).unwrap();
        wait_for(&g, "guest sees the live channel", |s| s["view"]["playback"]["media"]["kind"] == "live");
        let err = h.set_sharing(true, 8_000_000, true).unwrap_err();
        assert_eq!(err.status, 501);
        assert!(!err.message.contains("127.0.0.1") && !err.message.contains("password"));
        assert_eq!(g.snapshot()["media"], Value::Null);
        let taps = super::super::share::Taps::new();
        assert_eq!(live_watch(&h, "a", "live|h|7", &taps).unwrap_err().kind(), io::ErrorKind::Unsupported);
        h.play(&json!({ "media": live_media("live|t|8"), "playing": true, "atMs": 0 })).unwrap();
        h.set_sharing(true, 8_000_000, true).unwrap();
        assert_eq!(h.snapshot()["share"]["on"], true);
        h.set_sharing(false, 0, true).unwrap();
        g.shutdown_for_test();
        h.shutdown_for_test();
    }
}
