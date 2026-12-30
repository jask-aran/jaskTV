//! Watch together between devices: the host's app orders everything and every member is connected to the host only.
//! The account server hands over a code room's knock and answer (POST /v1/rooms, /v1/rooms/join, /v1/rooms/answer,
//! DELETE /v1/rooms); the hello and reply carry an iroh address and a one-time secret, and a connection without them
//! is closed. Until away.rs carries both ALPNs on its one endpoint, a room uses an endpoint of its own; chat and
//! reactions stay in RAM. Nothing starts until a room opens, and everything stops when it ends or is left.

use super::state::{Down, Follower, Has, Media, Member, No, Room, To, Up, View};
use crate::Core;
use iroh::endpoint::{presets, Connection, SendStream};
use iroh::{Endpoint, EndpointAddr, RelayMode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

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
const PING_EVERY: Duration = Duration::from_secs(2);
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
const REJOIN_FOR: Duration = if cfg!(test) { Duration::from_millis(700) } else { Duration::from_secs(55) };
/// How long one rejoin knock waits for the host's answer before knocking again.
const REJOIN_WAIT: Duration = if cfg!(test) { Duration::from_millis(200) } else { Duration::from_secs(8) };
/// How long between join attempts that failed to reach the account server.
const REJOIN_RETRY: Duration = if cfg!(test) { Duration::from_millis(60) } else { Duration::from_secs(2) };

fn clock() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as i64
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
}

#[derive(Serialize, Deserialize)]
struct Ack {
    ok: bool,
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
    addr: EndpointAddr,
    stop: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    stopped: Arc<AtomicBool>,
}

impl Net {
    fn start(relay: RelayMode, online: bool) -> Result<Arc<Net>, String> {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(Endpoint, EndpointAddr, tokio::runtime::Handle), String>>();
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
                let addr = end.addr();
                if ready_tx.send(Ok((end.clone(), addr, tokio::runtime::Handle::current()))).is_err() { return; }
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
            addr: got.1,
            handle: got.2,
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

    fn run<T: Send + 'static>(&self, f: impl std::future::Future<Output = T> + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        self.handle.spawn(async move { let _ = tx.send(f.await); });
        rx.recv().expect("the room runtime answered")
    }
}

impl Drop for Net {
    fn drop(&mut self) { self.signal_close(); }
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
    at: Instant,
}

struct Link {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    token: u64,
    conn: Connection,
}

struct HostState {
    room: Room,
    host_id: String,
    code: String,
    expires_at: i64,
    pending: HashMap<String, Knock>,
    admissions: HashMap<String, Admission>,
    conns: HashMap<String, Link>,
    next_token: u64,
    chat: Vec<Value>,
    reaction: Option<Value>,
    ended: bool,
    /// One seat-expiry timer is running for this host.
    sweep: bool,
    /// Send my stream: off unless the host turns it on, and good only for the item playing then.
    share: super::share::Share,
}

/// The item key sharing is granted for: the media the room is showing, never a URL or path.
fn share_item(media: Option<&Media>) -> Option<String> {
    media.map(|m| format!("{:?}|{}|{}", m.kind, m.title, m.channel.as_deref().unwrap_or("")))
}

struct GuestState {
    id: String,
    name: String,
    device: String,
    code: String,
    status: GuestStatus,
    error: Option<String>,
    refusal: Option<String>,
    view: Option<View>,
    follower: Follower,
    chat: Vec<Value>,
    reaction: Option<Value>,
    pending_secret: Option<String>,
    pending_ask: Option<String>,
    early: Option<(String, Option<String>)>,
    conn: Option<Connection>,
    tx: Option<mpsc::UnboundedSender<Vec<u8>>>,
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
        self.pending_secret = None;
        self.pending_ask = None;
        self.early = None;
        self.conn = None;
        self.tx = None;
    }
}

struct Shared {
    me: Me,
    rev: u64,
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
}

struct AnswerPlan {
    ask: String,
    reply: Option<String>,
    admission: Option<(String, Admission)>,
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
                    expires_at,
                    pending: HashMap::new(),
                    admissions: HashMap::new(),
                    conns: HashMap::new(),
                    next_token: 1,
                    chat: Vec::new(),
                    reaction: None,
                    ended: false,
                    sweep: false,
                    share: super::share::Share::new(id),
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
        });
        node.start_accept();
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
                    chat: Vec::new(),
                    reaction: None,
                    pending_secret: None,
                    pending_ask: None,
                    early: None,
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
        })
    }

    fn bump_locked(&self, s: &mut Shared) {
        s.rev = s.rev.wrapping_add(1);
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
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        match &s.me {
            Me::Host(h) => !h.ended,
            Me::Guest(g) => matches!(g.status, GuestStatus::Waiting | GuestStatus::Connecting | GuestStatus::Joined),
        }
    }

    fn is_host(&self) -> bool {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        matches!(&s.me, Me::Host(_))
    }

    fn snapshot(&self) -> Value {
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
                let wanted = in_room.then(|| g.follower.wanted(clock(), 0).map(|(playing, at)| json!({ "playing": playing, "atMs": at }))).flatten();
                let open = matches!(g.status, GuestStatus::Waiting | GuestStatus::Connecting | GuestStatus::Joined | GuestStatus::Reconnecting);
                json!({
                    "open": open, "ended": g.status == GuestStatus::Ended, "role": "guest", "you": g.id.clone(), "code": g.code.clone(),
                    "state": g.status.name(), "view": if in_room { g.view.clone() } else { None },
                    "sync": wanted, "chat": g.chat.clone(), "reaction": g.reaction.clone(), "refusal": g.refusal.clone(),
                    "error": g.error.clone(), "rev": s.rev,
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
        let hello = Hello { addr: self.net.addr.clone(), secret, id: g.id.clone(), device: g.device.clone() };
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
                    let outs = h.room.tick(node.now());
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
        let secret = jasktv_engine::random_hex(24);
        let reply = Reply { addr: self.net.addr.clone(), secret: secret.clone() };
        let text = serde_json::to_string(&reply).map_err(|_| Fail::server("Couldn't prepare the answer."))?;
        if text.len() > HELLO_MOST { return Err(Fail::server("The room's address is too long to pass on.")); }
        let adm = Admission {
            guest_secret: k.secret.clone(),
            hello_id: k.hello_id.clone(),
            id: k.id.clone(),
            name: k.name.clone(),
            device: k.device.clone(),
            at: Instant::now(),
        };
        Ok(AnswerPlan { ask: ask.into(), reply: Some(text), admission: Some((secret, adm)) })
    }

    /// Makes the reply secret valid before the account server passes it to the guest, who may dial at once.
    fn reserve_answer(&self, plan: &AnswerPlan) -> Result<(), Fail> {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("Only the host answers a knock.")); };
        if h.ended { return Err(Fail::conflict("The room has ended.")); }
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
        let tx = {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(g) = &s.me else { return Err(Fail::forbidden("This device is the host.")); };
            g.tx.clone().ok_or_else(|| Fail::conflict("Not connected to the room yet."))?
        };
        let bytes = frame_bytes(&up);
        if bytes.is_empty() { return Err(Fail::bad("That message is too long.")); }
        tx.send(bytes).map_err(|_| Fail::conflict("Not connected to the room yet."))?;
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
                let outs = h.room.host_plays(media, playing, at, now);
                let item = share_item(h.room.view().playback.media.as_ref());
                h.share.item_changed(item.as_deref());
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
                let outs = h.room.host_plays(media, old.playing, at, self.now());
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

    fn set_sharing(&self, on: bool, up_bps: u64, fits: bool) -> Result<(), Fail> {
        let outs = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("Only the host can send their stream.")); };
            if h.ended { return Err(Fail::conflict("The room has ended.")); }
            if on {
                match share_item(h.room.view().playback.media.as_ref()) {
                    Some(item) => { h.share.enable(&item, "video"); }
                    None => { h.share.disable(); }
                }
            } else {
                h.share.disable();
            }
            let outs = h.room.set_sharing(on, up_bps, fits);
            self.bump_locked(&mut s);
            outs
        };
        deliver_host(self, outs);
        Ok(())
    }

    fn end_room(&self) -> Result<(), Fail> {
        let outs = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { return Err(Fail::forbidden("Only the host can end the room.")); };
            if h.ended { return Ok(()); }
            h.ended = true;
            h.share.ended();
            let outs = h.room.end();
            self.bump_locked(&mut s);
            outs
        };
        deliver_host(self, outs);
        {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Me::Host(h) = &mut s.me {
                h.chat.clear();
                h.reaction = None;
                h.pending.clear();
                h.admissions.clear();
                h.conns.clear();
            }
            self.bump_locked(&mut s);
        }
        let net = self.net.clone();
        self.net.handle.spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            net.signal_close();
        });
        Ok(())
    }

    fn leave_guest(&self) {
        {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Me::Guest(g) = &mut s.me {
                if let Some(tx) = &g.tx { let _ = tx.send(frame_bytes(&Up::Bye)); }
                g.status = GuestStatus::Ended;
                g.view = None;
                g.chat.clear();
                g.reaction = None;
                g.pending_secret = None;
                g.pending_ask = None;
                g.early = None;
            }
            self.bump_locked(&mut s);
        }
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
    let end = node.net.end.clone();
    let Ok(Ok(conn)) = tokio::time::timeout(WITHIN, end.connect(addr, ALPN)).await else { node.fail_guest("Couldn't reach the host."); return; };
    let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(WITHIN, conn.open_bi()).await else { node.fail_guest("Couldn't open a room stream."); return; };
    let (id, name, device) = {
        let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Guest(g) = &s.me else { return; };
        (g.id.clone(), g.name.clone(), g.device.clone())
    };
    let auth = Auth { guest: guest_secret, reply: reply_secret, id };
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
    if !ack.is_some_and(|a| a.ok) {
        let _ = conn.close(1u8.into(), b"refused");
        node.fail_guest("The host didn't accept the connection.");
        return;
    }
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let mut send = send;
    let writer = tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if send.write_all(&bytes).await.is_err() { break; }
            if send.flush().await.is_err() { break; }
        }
        let _ = finish_stream(&mut send, LAST_WAIT).await;
    });
    let token = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Guest(g) = &mut s.me else { return; };
        if matches!(g.status, GuestStatus::Ended | GuestStatus::Refused | GuestStatus::Failed) {
            drop(s);
            let _ = conn.close(1u8.into(), b"gone");
            return;
        }
        g.conn_token = g.conn_token.wrapping_add(1);
        let token = g.conn_token;
        g.conn = Some(conn.clone());
        g.tx = Some(tx.clone());
        node.bump_locked(&mut s);
        token
    };
    let queued = tx.send(frame_bytes(&Up::Hello { name, device })).is_ok();
    let hello_sent = {
        #[cfg(test)]
        let forced = node.fail_hello.load(Ordering::SeqCst);
        #[cfg(not(test))]
        let forced = false;
        queued && !forced
    };
    if !hello_sent {
        let _ = conn.close(1u8.into(), b"gone");
        node.fail_guest("Couldn't say hello to the host.");
        return;
    }
    let pings = Arc::new(Mutex::new(HashMap::new()));
    let ping_tx = tx.clone();
    let ping_pings = pings.clone();
    let ping_task = node.net.handle.spawn(async move {
        let mut n = 0u64;
        loop {
            n += 1;
            ping_pings.lock().unwrap_or_else(|e| e.into_inner()).insert(n, clock());
            if ping_tx.send(frame_bytes(&Up::Ping { n })).is_err() { break; }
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
            }
            node.bump_locked(&mut s);
        }
        close
    };
    drop(tx);
    let _ = writer.await;
    let _ = conn.close(1u8.into(), if ended { b"ended" } else { b"gone" });
    if close { node.net.signal_close(); } else { node.begin_rejoin(); }
}

/// Tries to come back into the same room under the same seat for [REJOIN_FOR], knocking again when nobody answers.
fn rejoin(node: Arc<Node>) {
    let deadline = Instant::now() + REJOIN_FOR;
    loop {
        let (status, code) = {
            let s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Guest(g) = &s.me else { return; };
            (g.status, g.code.clone())
        };
        if status != GuestStatus::Reconnecting { node.clear_rejoining(); return; }
        if Instant::now() >= deadline { node.give_up_rejoin("Couldn't get back into the room."); return; }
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
    let admitted = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return; };
        if h.ended { return; }
        h.admissions.retain(|_, a| a.at.elapsed() < KEEP_PENDING);
        let ok = h.admissions.get(&auth.reply).is_some_and(|a| same(&a.guest_secret, &auth.guest) && a.hello_id == auth.id);
        if ok { h.admissions.remove(&auth.reply).map(|a| (a.id, a.name, a.device)) } else { None }
    };
    let Some((id, name, device)) = admitted else {
        let no = frame_bytes(&Ack { ok: false });
        let _ = write_last(&mut send, &no).await;
        let _ = conn.close(1u8.into(), b"refused");
        return;
    };
    let yes = frame_bytes(&Ack { ok: true });
    if !matches!(tokio::time::timeout(WITHIN, write_frame(&mut send, &yes)).await, Ok(Ok(()))) {
        let _ = conn.close(1u8.into(), b"handshake");
        return;
    }
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let mut send = send;
    let writer = tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if send.write_all(&bytes).await.is_err() { break; }
            if send.flush().await.is_err() { break; }
        }
        let _ = finish_stream(&mut send, LAST_WAIT).await;
    });
    let (token, old) = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return; };
        if h.ended { drop(s); let _ = conn.close(1u8.into(), b"ended"); return; }
        h.next_token = h.next_token.wrapping_add(1);
        let token = h.next_token;
        let old = h.conns.insert(id.clone(), Link { tx, token, conn: conn.clone() });
        node.bump_locked(&mut s);
        (token, old)
    };
    if let Some(old) = old { old.conn.close(1u8.into(), b"replaced"); }
    loop {
        let Ok(Some(bytes)) = read_frame(&mut recv, MOST).await else { break; };
        let Ok(mut up) = serde_json::from_slice::<Up>(&bytes) else { break; };
        let hello = matches!(&up, Up::Hello { .. });
        let bye = matches!(&up, Up::Bye);
        if hello { up = Up::Hello { name: name.clone(), device: device.clone() }; }
        let outs = {
            let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
            let Me::Host(h) = &mut s.me else { break; };
            if h.ended { break; }
            h.room.take(&id, up, node.now())
        };
        let refused = hello && outs.iter().any(|(to, d)| matches!(d, Down::No { .. }) && matches!(to, To::One(who) if who == &id));
        deliver_host(&node, outs);
        if refused || bye { break; }
    }
    let outs = {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Me::Host(h) = &mut s.me else { return; };
        let current = h.conns.get(&id).is_some_and(|l| l.token == token);
        if current {
            h.conns.remove(&id);
            h.share.left(&id);
            if !h.ended { let outs = h.room.lost(&id, node.now()); node.bump_locked(&mut s); outs } else { Vec::new() }
        } else { Vec::new() }
    };
    deliver_host(&node, outs);
    node.ensure_tick();
    let _ = writer.await;
    let _ = conn.close(1u8.into(), b"gone");
}

fn deliver_host(node: &Node, outs: Vec<(To, Down)>) {
    if outs.is_empty() { return; }
    let visible = outs.iter().any(|(_, d)| !matches!(d, Down::Pong { .. }));
    for (to, down) in outs {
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
                if go { targets.push(link.tx.clone()); }
            }
            targets
        };
        for tx in targets { let _ = tx.send(bytes.clone()); }
    }
    if visible {
        let mut s = node.shared.lock().unwrap_or_else(|e| e.into_inner());
        node.bump_locked(&mut s);
    }
}

/// A failure for the local app: a status and a short plain reason, never an address or secret.
#[derive(Debug)]
struct Fail {
    status: u16,
    message: String,
}

impl Fail {
    fn bad(m: impl Into<String>) -> Fail { Fail { status: 400, message: m.into() } }
    fn unauth() -> Fail { Fail { status: 401, message: "Sign in to use watch together.".into() } }
    fn forbidden(m: impl Into<String>) -> Fail { Fail { status: 403, message: m.into() } }
    fn not_found(m: impl Into<String>) -> Fail { Fail { status: 404, message: m.into() } }
    fn conflict(m: impl Into<String>) -> Fail { Fail { status: 409, message: m.into() } }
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
    let (client, token, _, _) = core.link.file_access().ok_or_else(Fail::unauth)?;
    let url = format!("{}{path}", client.base());
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout(Duration::from_secs(15)).build();
    let mut req = agent.request(method, &url).set("Authorization", &format!("Bearer {token}"));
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

fn current_node() -> Option<Arc<Node>> { SESSION.lock().unwrap_or_else(|e| e.into_inner()).clone() }

/// The local API's routes under `/api/room`: `parts` is what follows `room`.
pub(crate) fn handle(core: &Core, parts: &[&str], query: &HashMap<String, String>, body: Option<&[u8]>) -> (u16, Value) {
    let result = match parts {
        [] => get_room(query),
        ["open"] => open_route(core, body),
        ["join"] => join_route(core, body),
        ["answer"] => answer_route(core, body),
        ["leave"] => leave_route(core),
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
    let relay = relay_mode()?;
    let net = Net::start(relay, true).map_err(|_| Fail::server("Couldn't start the room connection."))?;
    let created = match account(core, "POST", "/v1/rooms", None) {
        Ok(v) => v,
        Err(e) => { net.stop_join(); return Err(e); }
    };
    let code = created["code"].as_str().filter(|c| !c.is_empty() && c.len() <= 16).map(str::to_string);
    let expires_at = created["expiresAt"].as_i64().unwrap_or(0);
    let Some(code) = code else {
        net.stop_join();
        return Err(Fail::server("The account server gave no room code."));
    };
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
    Ok(node.snapshot())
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
        account(core, "POST", "/v1/rooms/answer", Some(json!({ "ask": ask, "reply": reply }))).map(|_| ())
    })
}

/// Answers a knock: the admission is made valid before the reply is passed on, and taken out again if that fails.
fn answer_knock_with<F>(node: &Arc<Node>, ask: &str, allow: bool, push: F) -> Result<Value, Fail>
where
    F: FnOnce(&str, Option<&str>) -> Result<(), Fail>,
{
    let plan = node.plan_answer(ask, allow)?;
    node.reserve_answer(&plan)?;
    let reply = plan.reply.clone();
    if let Err(e) = push(&plan.ask, reply.as_deref()) {
        node.unreserve_answer(&plan);
        if e.status == 404 { node.finish_answer(plan); }
        return Err(e);
    }
    node.finish_answer(plan);
    Ok(node.snapshot())
}

fn end_route(core: &Core) -> Result<Value, Fail> {
    let _guard = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
    if !node.is_host() { return Err(Fail::forbidden("Only the host can end the room.")); }
    let code = { let s = node.shared.lock().unwrap_or_else(|e| e.into_inner()); match &s.me { Me::Host(h) => h.code.clone(), _ => String::new() } };
    node.end_room()?;
    clear_session(&node);
    if core.link.file_access().is_some() { let _ = account(core, "DELETE", "/v1/rooms", Some(json!({ "code": code }))); }
    Ok(json!({ "ok": true }))
}

fn leave_route(core: &Core) -> Result<Value, Fail> {
    let _guard = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let node = current_node().ok_or_else(|| Fail::not_found("No room is open."))?;
    if node.is_host() {
        let code = { let s = node.shared.lock().unwrap_or_else(|e| e.into_inner()); match &s.me { Me::Host(h) => h.code.clone(), _ => String::new() } };
        node.end_room()?;
        clear_session(&node);
        if core.link.file_access().is_some() { let _ = account(core, "DELETE", "/v1/rooms", Some(json!({ "code": code }))); }
    } else {
        node.leave_guest();
        clear_session(&node);
    }
    Ok(json!({ "ok": true }))
}

/// A live frame from the account server. With no room open this does nothing and starts nothing.
pub(crate) fn heard(_core: &Core, text: &str) {
    if !text.contains("\"t\":\"room\"") { return; }
    let Some(node) = current_node() else { return; };
    node.heard(text);
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "ABCD23";

    fn host() -> Arc<Node> {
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
            Ok(())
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
        assert_eq!(probe(&bad, h.net.addr.clone(), wrong_guest), Some(false), "a wrong guest secret is refused");
        let wrong_reply = json!({ "guest": hello_v["secret"], "reply": "not-the-host-secret", "id": "g0000002" });
        assert_eq!(probe(&bad, h.net.addr.clone(), wrong_reply), Some(false), "a wrong host secret is refused");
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
        assert_ne!(before, local, "the host assigns the seat, not the guest's hello");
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
        g.disconnect();
        wait_for(&h, "host marks the guest away", |s| {
            s["view"]["members"].as_array().is_some_and(|m| m.len() == 2 && m[1]["here"] == false)
        });
        // Move the host's room clock past the minute the seat is kept; the scheduled tick must expire it.
        h.set_offset(60_001);
        wait_for(&h, "the tick removes the gone seat", |s| {
            s["view"]["members"].as_array().is_some_and(|m| m.len() == 1 && m.iter().all(|x| x["id"] != gid.as_str()))
        });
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
}
