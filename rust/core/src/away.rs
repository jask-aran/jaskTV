//! The home server from somewhere else. A device that isn't at home reaches it straight, encrypted from one end to the other
//! (iroh), with no address to set up and no account but its own. What is carried is the server's own HTTP: a door on this
//! device, 127.0.0.1 and a port, leads to it, and is one more of the server's addresses (link.rs, `server_records`). So
//! whatever works at home works here, and still needs the server's secret.
//!
//! The two are introduced over the link they already have through the account server, sealed with the account key (far.rs):
//! each says which key it goes by and where it can be reached. A key is made anew by every run and kept nowhere, and one that
//! wasn't introduced is turned away. Where no straight way is found a relay passes the bytes on, unread. The public ones are too
//! slow for a film, so it says which it is ([`state`]).
//!
//! Nothing runs until a server that isn't near is linked and asked for something. The connection ends when it's been still.
use crate::Core;
use iroh::endpoint::{presets, Connection};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode};
use jasktv_engine::crypto::AccountKey;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const WEB: &[u8] = b"zedtv/web/1";
/// As long as a page waits for a server.
const WITHIN: Duration = Duration::from_secs(8);
/// A connection nobody uses is kept so long: a new one takes half a second, and one that is kept wakes a phone's radio.
const STILL: Duration = Duration::from_secs(90);
/// An introduction counts so long after it was last of use.
const KNOWN: Duration = Duration::from_secs(900);
/// Without a word from the other end for so long, it's gone.
const GONE: Duration = Duration::from_secs(9);
/// A transfer with no byte either way for this long is stalled and closed.
const STALL: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(60) };
/// So many requests of one device are served at once.
const AT_ONCE: usize = 24;
/// A sustained figure is of the last five minutes.
const FIGURE: Duration = Duration::from_secs(300);
/// So much waiting on the line makes a rate worth keeping.
const LEAST: Duration = Duration::from_millis(250);
/// And so many bytes: a small answer or a few bytes after an idle gap is no line.
const FEW: u64 = 512 << 10;
/// A read quicker than this was already buffered, not waiting on the line.
const BUFFERED: Duration = Duration::from_millis(1);
/// A write held this long means the reader is full, not that the line is slow.
const HELD: Duration = Duration::from_millis(20);
/// A write taking more than this many times the wait over a stretch means the reader, not the line, is holding it up.
const BUSY: u32 = 4;
/// A wait this long is an idle connection or a server thinking, not a transfer in progress.
const IDLE: Duration = Duration::from_secs(2);
/// A chunk either way.
const CHUNK: usize = 64 << 10;
const READ: usize = 16 << 10;

/// One sustained figure: bits a second over a stretch of transferring.
#[derive(Clone, Copy)]
pub(crate) struct Sample { at: Instant, bps: u64 }

#[derive(Default)]
pub(crate) struct Figure { samples: VecDeque<Sample> }

impl Figure {
    pub(crate) fn add(&mut self, at: Instant, bytes: u64, waited: Duration) {
        if bytes == 0 || waited < LEAST { return; }
        let nanos = waited.as_nanos().max(1);
        let bps = (u128::from(bytes) * 8 * 1_000_000_000 / nanos).min(u128::from(u64::MAX)) as u64;
        self.samples.push_back(Sample { at, bps });
        while self.samples.front().is_some_and(|s| at.saturating_duration_since(s.at) >= FIGURE) { self.samples.pop_front(); }
    }

    /// The best sustained figure still fresh, without pruning (for a shared read).
    pub(crate) fn fresh_bps(&self, at: Instant) -> Option<u64> {
        self.samples.iter().filter(|s| at.saturating_duration_since(s.at) < FIGURE).map(|s| s.bps).max()
    }

    pub(crate) fn bps(&mut self, at: Instant) -> Option<u64> {
        while self.samples.front().is_some_and(|s| at.saturating_duration_since(s.at) >= FIGURE) { self.samples.pop_front(); }
        self.samples.iter().map(|s| s.bps).max()
    }

    fn fresh(&self, at: Instant) -> bool { self.samples.back().is_some_and(|s| at.saturating_duration_since(s.at) < FIGURE) }
}

/// Keeps figures for lines that are still here: recent ones and a live line's empty one a request is about to fill.
fn prune_rates(rates: &mut HashMap<String, Arc<Mutex<Figure>>>, live: impl Fn(&str) -> bool, now: Instant) {
    rates.retain(|device, figure| live(device) && { let f = figure.lock().unwrap_or_else(|e| e.into_inner()); f.samples.is_empty() || f.fresh(now) });
}

/// Counts the bytes that arrived while the reader waited for them. Data already buffered behind a slow write, a
/// blocked write, the first byte after a request, and idle time are all left out.
struct Activity {
    sent: AtomicU64,
    last: Mutex<Instant>,
    line: Option<Arc<Activity>>,
    /// Bytes are waiting for our own player to take them: it is paused or full, and nothing is stalled.
    held: std::sync::atomic::AtomicBool,
}

impl Default for Activity {
    fn default() -> Self { Self { sent: AtomicU64::new(0), last: Mutex::new(Instant::now()), line: None, held: Default::default() } }
}

impl Activity {
    /// One request's activity, also keeping its line's last movement current.
    fn on(line: Arc<Activity>) -> Self { Self { line: Some(line), ..Default::default() } }
    fn sent(&self) {
        self.sent.fetch_add(1, Ordering::SeqCst);
        self.touch();
    }
    fn touch(&self) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        if let Some(l) = &self.line { *l.last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now(); }
    }
    fn hold(&self, on: bool) { self.held.store(on, Ordering::SeqCst); self.touch(); }
    fn idle(&self) -> Duration {
        if self.held.load(Ordering::SeqCst) { return Duration::ZERO; }
        self.last.lock().unwrap_or_else(|e| e.into_inner()).elapsed()
    }
    fn changed(&self, seen: &mut u64) -> bool {
        let now = self.sent.load(Ordering::SeqCst);
        if now == *seen { false } else { *seen = now; true }
    }
}

struct Meter {
    bytes: u64,
    waited: Duration,
    wrote: Duration,
    figure: Arc<Mutex<Figure>>,
    activity: Option<Arc<Activity>>,
    /// The line this request measures, so a pruned figure is put back when a stretch is recorded.
    device: Option<String>,
    seen: u64,
    underway: bool,
    /// A write was held, so what comes out of the source's buffer is not the line yet.
    draining: bool,
}

impl Meter {
    fn new(figure: Arc<Mutex<Figure>>, activity: Option<Arc<Activity>>) -> Self {
        Self { bytes: 0, waited: Duration::ZERO, wrote: Duration::ZERO, figure, activity, device: None, seen: 0, underway: false, draining: false }
    }

    fn for_device(figure: Arc<Mutex<Figure>>, activity: Option<Arc<Activity>>, device: &str) -> Self {
        Self { device: Some(device.to_string()), ..Self::new(figure, activity) }
    }

    fn reset(&mut self) { self.bytes = 0; self.waited = Duration::ZERO; self.wrote = Duration::ZERO; }

    /// A read returned `bytes` after waiting `wait`. Quick reads are normal on a bursty line: only writes that
    /// keep the reader waiting say the player is full.
    fn read(&mut self, bytes: u64, wait: Duration) {
        let asked = match &self.activity { Some(a) => a.changed(&mut self.seen), None => false };
        if asked || !self.underway {
            self.underway = true;
            self.draining = false;
            self.reset();
            return;
        }
        if wait >= IDLE {
            self.underway = false;
            self.draining = false;
            self.reset();
            return;
        }
        if self.draining {
            if wait < BUFFERED { return; }
            self.draining = false;
            self.reset();
        }
        // Bytes read with no wait at all while writes took time were already buffered.
        if self.wrote > Duration::ZERO && self.waited.is_zero() || self.wrote > self.waited.saturating_mul(BUSY) {
            self.draining = true;
            self.reset();
            return;
        }
        if bytes == 0 { return; }
        self.bytes = self.bytes.saturating_add(bytes);
        self.waited = self.waited.saturating_add(wait);
        if self.bytes >= FEW && self.waited >= LEAST {
            // Writes are part of the stretch: without them a slow player would make the line look faster.
            self.figure.lock().unwrap_or_else(|e| e.into_inner()).add(Instant::now(), self.bytes, self.waited.saturating_add(self.wrote));
            if let Some(device) = &self.device {
                with(|s| {
                    if s.lines.get(device).is_some_and(|l| l.conn.close_reason().is_none())
                        && !s.rates.get(device).is_some_and(|held| Arc::ptr_eq(held, &self.figure)) {
                        s.rates.insert(device.clone(), self.figure.clone());
                    }
                });
            }
            self.reset();
        }
    }

    /// A busy write means the reader, not the line, is holding things up: drop the partial stretch and ignore what
    /// was already buffered until a read has to wait on the line again.
    fn wrote(&mut self, took: Duration, wait: Duration) {
        self.wrote = self.wrote.saturating_add(took);
        if took >= HELD || (took >= BUFFERED && took > wait) || self.wrote > self.waited.saturating_mul(BUSY) {
            self.draining = true;
            self.reset();
        }
    }
}

/// Copies one way. `meter` times only the wait for more from `from`, and only while a transfer is moving.
async fn pump<R, W>(mut from: R, mut to: W, cap: usize, mut meter: Option<Meter>, activity: Option<Arc<Activity>>) -> std::io::Result<u64>
where R: AsyncRead + Unpin, W: AsyncWrite + Unpin {
    let mut buf = vec![0u8; cap];
    let mut total = 0u64;
    loop {
        let at = Instant::now();
        let n = from.read(&mut buf).await?;
        let wait = at.elapsed();
        if n == 0 { let _ = to.shutdown().await; return Ok(total); }
        if let Some(a) = &activity { a.sent(); }
        // What comes down is movement as well, and so is a wait for the player to take it.
        let down = meter.as_ref().and_then(|m| m.activity.clone());
        if let Some(a) = &down { a.hold(true); }
        let wrote = Instant::now();
        let done = to.write_all(&buf[..n]).await;
        let took = wrote.elapsed();
        if let Some(a) = &down { a.hold(false); }
        done?;
        total += n as u64;
        if let Some(m) = meter.as_mut() {
            m.read(n as u64, wait);
            m.wrote(took, wait);
        }
    }
}

/// Both ways at once, either one's failure ending the other, while a clean end still closes only its own half.
async fn both<A, B>(a: A, b: B) -> std::io::Result<(u64, u64)>
where A: Future<Output = std::io::Result<u64>>, B: Future<Output = std::io::Result<u64>> {
    tokio::try_join!(a, b)
}

/// The account device and sign-in generation that own an introduction or a live tunnel.
type Owner = (String, AccountKey);

struct Line {
    id: u64,
    conn: Connection,
    /// Requests in flight on this line.
    active: usize,
    /// Last byte either way on this line.
    activity: Arc<Activity>,
}

struct Known {
    /// The account device that asked to be let in.
    device: String,
    /// This core's account identity when it was introduced.
    owner: Owner,
    at: Instant,
}

struct Carried {
    id: u64,
    endpoint: EndpointId,
    conn: Connection,
    device: String,
    owner: Owner,
}

#[derive(Default)]
struct State {
    end: Option<Endpoint>,
    /// Doors to other devices, by device: their ports.
    doors: HashMap<String, u16>,
    lines: HashMap<String, Line>,
    /// The last five minutes' sustained figures, by device.
    rates: HashMap<String, Arc<Mutex<Figure>>>,
    /// The keys that were introduced, and their account device and sign-in generation.
    known: HashMap<EndpointId, Known>,
    /// Connections let in through those introductions, to close when one is revoked.
    carried: Vec<Carried>,
    /// The account device behind each local HTTP connection carried in.
    players: HashMap<std::net::SocketAddr, String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static CORE: Mutex<Weak<Core>> = Mutex::new(Weak::new());

/// Whose HTTP is carried, and who asks. Starts nothing.
pub(crate) fn begin(core: &Arc<Core>) { *CORE.lock().unwrap() = Arc::downgrade(core); }

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T { f(STATE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(State::default)) }

/// The one thread all of it runs on, started by the first that needs it.
fn runtime() -> Option<tokio::runtime::Handle> {
    static RUNS: OnceLock<Option<tokio::runtime::Handle>> = OnceLock::new();
    RUNS.get_or_init(|| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        let handle = rt.handle().clone();
        std::thread::Builder::new().name("away".into()).spawn(move || rt.block_on(std::future::pending::<()>())).ok()?;
        Some(handle)
    }).clone()
}

/// Every device's door has the same number each time, so what was kept from the server still counts after a start.
fn number(device: &str) -> u16 {
    use sha2::Digest;
    let d = sha2::Sha256::digest(device.as_bytes());
    20000 + u16::from_be_bytes([d[0], d[1]]) % 20000
}

/// The address that leads to `device`, where there's a door to it.
pub(crate) fn base(device: &str) -> Option<String> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.doors.get(device).map(|p| format!("http://127.0.0.1:{p}"))
}

/// Whether an address is a door, and so not at home though it is on this device.
pub(crate) fn is_door(base: &str) -> bool {
    let Some(port) = base.strip_prefix("http://127.0.0.1:").and_then(|p| p.split('/').next()?.parse::<u16>().ok()) else { return false };
    STATE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.doors.values().any(|p| *p == port))
}

/// The home server is linked through the account server only: it gets a door. Nobody goes through it yet.
pub(crate) fn offer(device: &str) {
    let Some(core) = CORE.lock().unwrap().upgrade() else { return };
    if !core.link.in_app() || base(device).is_some() { return; }
    let Some(rt) = runtime() else { return };
    let device = device.to_string();
    rt.spawn(async move {
        let door = match TcpListener::bind(("127.0.0.1", number(&device))).await { Ok(d) => d, Err(_) => match TcpListener::bind("127.0.0.1:0").await { Ok(d) => d, Err(e) => return eprintln!("away: no door: {e}") } };
        let Ok(at) = door.local_addr() else { return };
        with(|s| s.doors.insert(device.clone(), at.port()));
        crate::logins::server_changed();
        while let Ok((tcp, _)) = door.accept().await {
            let (core, device) = (core.clone(), device.clone());
            tokio::spawn(async move { if let Err(e) = through(&core, &device, tcp).await { eprintln!("away: {e}"); } });
        }
    });
}

/// One request's bytes, both ways, until either end is done.
async fn through(core: &Arc<Core>, device: &str, mut tcp: TcpStream) -> Result<(), String> {
    let _ = tcp.set_nodelay(true);
    let line = tokio::time::timeout(WITHIN, line(core, device)).await.map_err(|_| "home doesn't answer")??;
    let (send, recv) = line.conn.open_bi().await.map_err(|e| e.to_string())?;
    let figure = with(|s| s.rates.entry(device.to_string()).or_default().clone());
    let _ = exchange(send, recv, tcp, figure, line.activity.clone(), Some(device), STALL).await;
    Ok(())
}

/// Copies both ways on one opened stream, closing it when neither way moves for `limit`.
async fn exchange<S, R>(send: S, recv: R, tcp: TcpStream, figure: Arc<Mutex<Figure>>, line: Arc<Activity>, device: Option<&str>, limit: Duration) -> std::io::Result<(u64, u64)>
where S: AsyncWrite + Unpin, R: AsyncRead + Unpin {
    let activity = Arc::new(Activity::on(line));
    let (mut send, mut recv) = (send, recv);
    let (mut tcp_r, mut tcp_w) = tokio::io::split(tcp);
    let meter = match device {
        Some(d) => Meter::for_device(figure, Some(activity.clone()), d),
        None => Meter::new(figure, Some(activity.clone())),
    };
    let (up, down) = (pump(&mut tcp_r, &mut send, READ, None, Some(activity.clone())),
        pump(&mut recv, &mut tcp_w, CHUNK, Some(meter), None));
    tokio::select! {
        r = both(up, down) => r,
        _ = stalled(&activity, limit) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "stalled")),
    }
}

/// Waits until `activity` has seen no byte for `limit`.
async fn stalled(activity: &Activity, limit: Duration) {
    let step = (limit / 4).max(Duration::from_millis(1));
    loop {
        tokio::time::sleep(step).await;
        if activity.idle() >= limit { return; }
    }
}

/// A line in use by one request, and its count kept until that request ends.
struct OnLine { device: String, id: u64, conn: Connection, activity: Arc<Activity> }

impl Drop for OnLine {
    fn drop(&mut self) {
        self.activity.touch();
        with(|s| if let Some(l) = s.lines.get_mut(&self.device).filter(|l| l.id == self.id) {
            l.active = l.active.saturating_sub(1);
        });
    }
}

/// The connection to `device`: the one there is, or a new one.
async fn line(core: &Arc<Core>, device: &str) -> Result<OnLine, String> {
    // One at a time, or the first page would make as many as it has pictures.
    static MAKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = MAKING.lock().await;
    if let Some((id, conn, activity)) = with(|s| s.lines.get_mut(device).filter(|l| l.conn.close_reason().is_none()).map(|l| {
        l.active += 1;
        (l.id, l.conn.clone(), l.activity.clone())
    })) {
        return Ok(OnLine { device: device.to_string(), id, conn, activity });
    }
    let end = endpoint(core).await?;
    let mine = json!({ "addr": end.addr() });
    let (c, d) = (core.clone(), device.to_string());
    let got = tokio::task::spawn_blocking(move || c.lan.ask_with(&d, "/away", Some(&mine), WITHIN)).await.ok().flatten().ok_or("home isn't linked")?;
    let addr: EndpointAddr = serde_json::from_slice::<Value>(&got.body).ok().and_then(|v| serde_json::from_value(v["addr"].clone()).ok()).ok_or("home doesn't know this way")?;
    let new = end.connect(addr, WEB).await.map_err(|e| format!("no way home: {e}"))?;
    let id = NEXT_LINE.fetch_add(1, Ordering::SeqCst);
    let activity = Arc::new(Activity::default());
    with(|s| s.lines.insert(device.to_string(), Line { id, conn: new.clone(), active: 1, activity: activity.clone() }));
    Ok(OnLine { device: device.to_string(), id, conn: new, activity })
}

static NEXT_LINE: AtomicU64 = AtomicU64::new(1);
static NEXT_CARRIED: AtomicU64 = AtomicU64::new(1);

/// This device as others reach it, made when the first needs it.
async fn endpoint(core: &Arc<Core>) -> Result<Endpoint, String> {
    static MAKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = MAKING.lock().await;
    if let Some(e) = with(|s| s.end.clone().filter(|e| !e.is_closed())) { return Ok(e); }
    // A relay of one's own, for tests and for whoever runs one.
    let relay = match std::env::var("JASKTV_RELAY").ok().filter(|u| !u.is_empty()) {
        Some(u) => RelayMode::Custom(iroh::RelayMap::from_iter([u.parse::<iroh::RelayUrl>().map_err(|e| e.to_string())?])),
        None => RelayMode::Default,
    };
    let quic = iroh::endpoint::QuicTransportConfig::builder().keep_alive_interval(GONE / 3).max_idle_timeout(GONE.try_into().ok()).build();
    let mut b = Endpoint::builder(presets::Minimal).alpns(vec![WEB.to_vec()]).relay_mode(relay).transport_config(quic);
    if std::env::var_os("JASKTV_RELAY_ONLY").is_some() { b = b.clear_ip_transports(); }
    let end = b.bind().await.map_err(|e| e.to_string())?;
    // Its own addresses are known at once, a relay's after asking one. Without the internet there's none to wait for.
    let _ = tokio::time::timeout(Duration::from_secs(3), end.online()).await;
    with(|s| s.end = Some(end.clone()));
    let (e, c) = (end.clone(), core.clone());
    tokio::spawn(async move { while let Some(i) = e.accept().await { tokio::spawn(taken(c.clone(), i)); } });
    tokio::spawn(rest(end.clone()));
    Ok(end)
}

/// Retires lines that are not carrying a request or moving bytes, and old introductions. True when nothing is left.
fn sweep(s: &mut State, now: Instant) -> bool {
    s.lines.retain(|_, l| {
        let busy = l.conn.close_reason().is_none() && (l.active > 0 || l.activity.idle() < STILL);
        if !busy && l.conn.close_reason().is_none() { l.conn.close(0u8.into(), b"still"); }
        busy
    });
    let carried: Vec<EndpointId> = s.carried.iter().map(|c| c.endpoint).collect();
    s.known.retain(|id, k| now.saturating_duration_since(k.at) < KNOWN || carried.contains(id));
    let live: Vec<String> = s.lines.keys().cloned().collect();
    prune_rates(&mut s.rates, |d| live.iter().any(|l| l == d), now);
    s.lines.is_empty() && s.known.is_empty()
}

/// Ends connections nobody used for a while, and with the last of them the rest.
async fn rest(end: Endpoint) {
    loop {
        tokio::time::sleep(STILL / 4).await;
        let over = with(|s| {
            let over = sweep(s, Instant::now());
            if over { s.end = None; }
            over
        });
        if over { return end.close().await; }
    }
}

/// This core's account identity now, which owns every introduction it accepts.
fn owner_of(core: &Core) -> Option<Owner> { core.link.mesh_identity() }

/// Whether an introduction still belongs to `owner` and a device on the roster.
fn admitted(id: EndpointId, owner: Option<&Owner>, allowed: impl Fn(&str) -> bool) -> Option<(String, Owner)> {
    let (device, kowner) = with(|s| s.known.get(&id).map(|k| (k.device.clone(), k.owner.clone())))?;
    let ok = owner == Some(&kowner) && allowed(&device);
    if !ok { with(|s| { s.known.remove(&id); }); }
    ok.then_some((device, kowner))
}

/// Whether the connection's far end is still introduced to this account; if not, it's closed.
fn introduced(c: &Connection, owner: Option<&Owner>, allowed: impl Fn(&str) -> bool) -> Option<(String, Owner)> {
    let got = admitted(c.remote_id(), owner, allowed);
    if got.is_none() { c.close(1u8.into(), b"not introduced"); }
    got
}

fn close_carried(state: &mut State, mut matches: impl FnMut(&Carried) -> bool) {
    let mut closed = Vec::new();
    state.carried.retain(|c| {
        if matches(c) {
            c.conn.close(1u8.into(), b"revoked");
            closed.push(c.device.clone());
            false
        } else { true }
    });
    if closed.is_empty() { return; }
    let still: Vec<String> = state.carried.iter().map(|c| c.device.clone()).collect();
    state.players.retain(|_, d| !closed.contains(&*d) || still.contains(&*d));
}

fn revoke(s: &mut State, devices: &[String]) {
    s.known.retain(|_, k| !devices.contains(&k.device));
    close_carried(s, |c| devices.contains(&c.device));
    s.lines.retain(|device, l| {
        if devices.contains(device) { l.conn.close(1u8.into(), b"revoked"); false } else { true }
    });
    s.rates.retain(|d, _| !devices.contains(d));
    s.doors.retain(|d, _| !devices.contains(d));
}

/// Devices taken off the account: their introductions and live tunnels end, and their lines close.
pub(crate) fn revoked(devices: &[String]) {
    if devices.is_empty() { return; }
    with(|s| revoke(s, devices));
}

fn clear_account(s: &mut State) {
    s.known.clear();
    close_carried(s, |_| true);
    for (_, l) in s.lines.drain() { l.conn.close(1u8.into(), b"account changed"); }
    s.rates.clear();
    s.doors.clear();
}

/// This core's account changed (signed out, or in again): nothing introduced or carried before counts.
pub(crate) fn account_changed() { with(clear_account); }

/// A device comes in: one that was introduced gets this server's own HTTP, which asks for the secret as it does at home.
async fn taken(core: Arc<Core>, incoming: iroh::endpoint::Incoming) {
    let Ok(Ok(c)) = tokio::time::timeout(WITHIN, async { incoming.await }).await else { return };
    let port = match core.link.share_port() { 0 if !core.link.in_app() => core.listen.rsplit_once(':').and_then(|(_, p)| p.parse().ok()).unwrap_or(0), p => p };
    let id = c.remote_id();
    let owner = owner_of(&core);
    let Some((device, owner)) = introduced(&c, owner.as_ref(), |d| core.lan.allowed(d)) else { return };
    if port == 0 { c.close(1u8.into(), b"no port"); return; }
    let conn_id = NEXT_CARRIED.fetch_add(1, Ordering::SeqCst);
    with(|s| s.carried.push(Carried { id: conn_id, endpoint: id, conn: c.clone(), device: device.clone(), owner: owner.clone() }));
    let (check_core, check_device, check_owner) = (core.clone(), device.clone(), owner);
    let check = move || {
        owner_of(&check_core).as_ref() == Some(&check_owner)
            && check_core.lan.allowed(&check_device)
            && with(|s| match s.known.get_mut(&id) {
                Some(k) if k.device == check_device && k.owner == check_owner => { k.at = Instant::now(); true }
                _ => false,
            })
    };
    if !check() {
        c.close(1u8.into(), b"revoked");
        with(|s| s.carried.retain(|x| x.id != conn_id));
        return;
    }
    carry(c, port, device, check).await;
    with(|s| s.carried.retain(|x| x.id != conn_id));
}

/// Each stream of `c` is a request to the server on this device's `port`. `check`: whether it is still wanted; called
/// with every one.
async fn carry(c: Connection, port: u16, device: String, check: impl Fn() -> bool + Send + Sync + Clone + 'static) {
    let room = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    while let Ok((mut send, mut recv)) = c.accept_bi().await {
        if !check() {
            c.close(1u8.into(), b"revoked");
            break;
        }
        let (room, device, check) = (room.clone(), device.clone(), check.clone());
        tokio::spawn(async move {
            let Ok(_seat) = room.acquire_owned().await else { return };
            if !check() { return; }
            let Ok(mut web) = TcpStream::connect(("127.0.0.1", port)).await else { return };
            let _ = web.set_nodelay(true);
            let local = web.local_addr().ok();
            if let Some(a) = local { with(|s| { s.players.insert(a, device.clone()); }); }
            let (mut web_r, mut web_w) = tokio::io::split(web);
            let (up, down) = (pump(&mut recv, &mut web_w, READ, None, None), pump(&mut web_r, &mut send, CHUNK, None, None));
            let _ = both(up, down).await;
            if let Some(a) = local { with(|s| if s.players.get(&a).is_some_and(|d| d == &device) { s.players.remove(&a); }); }
        });
    }
}

/// The account device behind a local HTTP connection carried in, if it is one of ours.
pub(crate) fn carried_device(addr: std::net::SocketAddr) -> Option<String> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.players.get(&addr).cloned()
}

thread_local! { static ASKING: RefCell<Option<String>> = const { RefCell::new(None) }; }

/// The account device whose ask is being answered on this thread (lanpeer.rs).
pub(crate) fn asking<T>(device: &str, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<String>);
    impl Drop for Restore { fn drop(&mut self) { ASKING.with(|a| *a.borrow_mut() = self.0.take()); } }
    let old = ASKING.with(|a| a.borrow_mut().replace(device.to_string()));
    let _restore = Restore(old);
    f()
}

fn asker() -> Option<String> { ASKING.with(|a| a.borrow().clone()) }

/// A linked device of this account asks to be let in, and says which key it goes by. The asker is the account
/// device that sent the request (lanpeer.rs); its introduction is bound to that device and this core's sign-in.
pub(crate) fn asked(body: Option<&Value>) -> Option<Value> {
    let core = CORE.lock().unwrap().upgrade()?;
    if !core.link.serves() { return None; }
    let device = asker()?;
    if !core.lan.allowed(&device) { return None; }
    let owner = owner_of(&core)?;
    let addr: EndpointAddr = serde_json::from_value(body?["addr"].clone()).ok()?;
    let end = runtime()?.block_on(endpoint(&core)).inspect_err(|e| eprintln!("away: {e}")).ok()?;
    with(|s| {
        let changed = s.known.insert(addr.id, Known { device: device.clone(), owner: owner.clone(), at: Instant::now() })
            .is_some_and(|old| old.device != device || old.owner != owner);
        if changed { close_carried(s, |c| c.endpoint == addr.id); }
    });
    Some(json!({ "addr": end.addr() }))
}

/// How many bits a second a file of `bytes` over `seconds` needs.
pub(crate) fn need(bytes: u64, seconds: f64) -> Option<u64> {
    if bytes == 0 || !(seconds > 0.0) || !seconds.is_finite() { return None; }
    Some((bytes as f64 * 8.0 / seconds).ceil() as u64)
}

/// Whether a line at `bps` can carry a copy. A length or size nobody knows doesn't count as too slow.
pub(crate) fn fits(bps: u64, bytes: u64, seconds: f64) -> bool {
    need(bytes, seconds).is_none_or(|n| n <= bps)
}

/// The first copy in order that fits a known slow line, when that isn't the first. None: leave the order alone.
pub(crate) fn choice<'a>(rows: impl IntoIterator<Item = &'a Value>, bps: Option<u64>, seconds: Option<f64>) -> Option<usize> {
    let bps = bps?;
    let seconds = seconds?;
    let size = |r: &Value| r["size"].as_u64().filter(|n| *n > 0);
    let mut rows = rows.into_iter();
    let first = size(rows.next()?)?;
    if fits(bps, first, seconds) { return None; }
    rows.position(|r| size(r).is_some_and(|n| fits(bps, n, seconds))).map(|n| n + 1)
}

/// Only the open line behind this door can say how fast its files will come.
pub(crate) fn bps_at(base: &str) -> Option<u64> {
    let port = base.strip_prefix("http://127.0.0.1:")?.parse::<u16>().ok()?;
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let State { doors, lines, rates, .. } = guard.as_mut()?;
    let mut devices = doors.iter().filter(|(_, p)| **p == port);
    let (device, _) = devices.next()?;
    if devices.next().is_some() || lines.get(device)?.conn.close_reason().is_some() { return None; }
    let bps = rates.get_mut(device)?.lock().unwrap_or_else(|e| e.into_inner()).bps(Instant::now());
    bps
}

/// Devices reached this way now: whether straight or by a relay, and how fast it has been.
pub(crate) fn state() -> Value {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = guard.as_mut() else { return json!([]) };
    let now = Instant::now();
    let lines: Vec<(String, Connection)> = s.lines.iter().map(|(d, l)| (d.clone(), l.conn.clone())).collect();
    let rows: Vec<Value> = lines.into_iter().filter(|(_, c)| c.close_reason().is_none()).map(|(d, c)| {
        let p = c.paths();
        let on = p.iter().find(|p| p.is_selected());
        let mut row = json!({ "device": d, "straight": on.as_ref().is_some_and(|p| !p.is_relay()), "ms": on.map(|p| p.rtt().as_millis() as u64) });
        if let Some(bps) = s.rates.get_mut(&d).and_then(|f| f.lock().unwrap_or_else(|e| e.into_inner()).bps(now)) { row["bps"] = json!(bps); }
        row
    }).collect();
    json!(rows)
}

/// A live line to `device` for a test, with `bps` as its figure when one is given.
#[cfg(test)]
pub(crate) fn with_line_for_test<R>(device: &str, bps: Option<u64>, f: impl FnOnce() -> R) -> R {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async move {
        let home = Endpoint::builder(presets::Minimal).alpns(vec![WEB.to_vec()]).relay_mode(RelayMode::Disabled).bind().await.unwrap();
        let out = Endpoint::builder(presets::Minimal).alpns(vec![WEB.to_vec()]).relay_mode(RelayMode::Disabled).bind().await.unwrap();
        let addr = home.addr();
        let keep = tokio::spawn(async move {
            if let Some(incoming) = home.accept().await {
                if let Ok(c) = incoming.await { let _ = c.closed().await; }
            }
        });
        let c = out.connect(addr, WEB).await.unwrap();
        with(|s| {
            s.doors.insert(device.to_string(), number(device));
            s.lines.insert(device.to_string(), Line { id: NEXT_LINE.fetch_add(1, Ordering::SeqCst), conn: c, active: 0, activity: Arc::new(Activity::default()) });
            if let Some(bps) = bps {
                let mut f = Figure::default();
                f.samples.push_back(Sample { at: Instant::now(), bps });
                s.rates.insert(device.to_string(), Arc::new(Mutex::new(f)));
            }
        });
        let got = f();
        with(|s| { s.doors.remove(device); s.lines.remove(device); s.rates.remove(device); });
        keep.abort();
        got
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    async fn here() -> Endpoint { Endpoint::builder(presets::Minimal).alpns(vec![WEB.to_vec()]).relay_mode(RelayMode::Disabled).bind().await.unwrap() }

    /// A server that says back what it's asked, and how it was asked for: `n` bytes for "n".
    fn web() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || for s in l.incoming() {
            let mut s = s.unwrap();
            std::thread::spawn(move || { let mut q = String::new(); s.read_to_string(&mut q).unwrap(); let _ = s.write_all(&vec![b'x'; q.parse().unwrap()]); });
        });
        port
    }

    #[test]
    fn bytes_come_whole_and_several_at_once() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (home, out, port) = (here().await, here().await, web());
            let addr = home.addr();
            tokio::spawn(async move { let c = home.accept().await.unwrap().await.unwrap(); carry(c, port, "test".into(), || true).await; });
            let c = out.connect(addr, WEB).await.unwrap();
            let one = |n: usize| { let c = c.clone(); async move { let (mut s, mut r) = c.open_bi().await.unwrap(); s.write_all(n.to_string().as_bytes()).await.unwrap(); s.finish().unwrap(); r.read_to_end(64 << 20).await.unwrap().len() } };
            assert_eq!(tokio::join!(one(5 << 20), one(3), one(0)), (5 << 20, 3, 0));
        });
    }

    #[test]
    fn one_that_was_not_introduced_gets_nothing() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (home, friend, stranger) = (here().await, here().await, here().await);
            let (addr, home2) = (home.addr(), home.clone());
            let owner: Owner = ("me".into(), [7; 32]);
            with(|s| s.known.insert(friend.id(), Known { device: "friend".into(), owner: owner.clone(), at: Instant::now() }));
            let ids = tokio::spawn(async move { let mut let_in = vec![]; for _ in 0..2 { let c = home.accept().await.unwrap().await.unwrap(); let known = introduced(&c, Some(&owner), |_| true).is_some(); let_in.push(known); if known { c.closed().await; } } let_in });
            let c = friend.connect(addr.clone(), WEB).await.unwrap(); c.close(0u8.into(), b"");
            let c = stranger.connect(addr, WEB).await.unwrap();
            let why = c.closed().await;
            assert!(matches!(&why, iroh::endpoint::ConnectionError::ApplicationClosed(e) if e.reason.as_ref() == b"not introduced"), "{why}");
            assert_eq!(ids.await.unwrap(), [true, false]);
            drop(home2);
            with(|s| s.known.remove(&friend.id()));
        });
    }

    #[test]
    fn a_door_is_not_at_home_and_keeps_its_number() {
        assert_eq!(number("abc"), number("abc"));
        assert!((20000..40000).contains(&number("abc")));
        assert!(base("nobody").is_none() && !is_door("http://127.0.0.1:7000"));
        with(|s| s.doors.insert("home".into(), 23456));
        assert_eq!(base("home").as_deref(), Some("http://127.0.0.1:23456"));
        assert!(is_door("http://127.0.0.1:23456/s/x") && !crate::api::at_home("http://127.0.0.1:23456") && crate::api::at_home("http://127.0.0.1:7000"));
        with(|s| s.doors.remove("home"));
    }
    /// A slow line makes the reader wait; a full player's buffered burst does not look fast.
    #[test]
    fn a_full_player_is_not_taken_for_a_slow_line() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let slow = Arc::new(Mutex::new(Figure::default()));
            let (mut src, from) = tokio::io::duplex(64 << 10);
            let (to, mut keep) = tokio::io::duplex(64 << 10);
            let feed = tokio::spawn(async move {
                for _ in 0..40 { src.write_all(&[b'x'; 16 << 10]).await.unwrap(); tokio::time::sleep(Duration::from_millis(8)).await; }
                src.shutdown().await.unwrap();
            });
            let drain = tokio::spawn(async move { let mut b = [0u8; 16 << 10]; while keep.read(&mut b).await.unwrap() > 0 {} });
            pump(from, to, READ, Some(Meter::new(slow.clone(), None)), None).await.unwrap();
            feed.await.unwrap(); drain.await.unwrap();
            let got = slow.lock().unwrap().bps(Instant::now()).expect("a sustained rate on a slow line");
            assert!(got > 1_000_000 && got < 100_000_000, "{got}");

            // A megabyte already buffered behind a slow reader, then a trickle that waits.
            let full = Arc::new(Mutex::new(Figure::default()));
            let (mut src, from) = tokio::io::duplex(2 << 20);
            let (to, mut drained) = tokio::io::duplex(16 << 10);
            let writer = tokio::spawn(async move {
                src.write_all(&vec![b'x'; 1 << 20]).await.unwrap();
                for _ in 0..12 { src.write_all(&[b'y'; 8 << 10]).await.unwrap(); tokio::time::sleep(Duration::from_millis(30)).await; }
                src.shutdown().await.unwrap();
            });
            let reader = tokio::spawn(async move {
                let mut b = [0u8; 16 << 10];
                let mut seen = 0usize;
                while let Ok(n) = drained.read(&mut b).await {
                    if n == 0 { break; }
                    seen += n;
                    if seen % (64 << 10) == 0 { tokio::time::sleep(Duration::from_millis(5)).await; }
                }
            });
            pump(from, to, CHUNK, Some(Meter::new(full.clone(), None)), None).await.unwrap();
            writer.await.unwrap(); reader.await.unwrap();
            let got = full.lock().unwrap().bps(Instant::now());
            assert!(got.is_none_or(|b| b < 5_000_000), "a full player's buffered burst is not a fast line: {got:?}");
        });
    }

    /// A small answer or a burst after the server thought is not a line rate.
    #[test]
    fn an_answer_or_a_thought_is_not_a_line_rate() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let answer = Arc::new(Mutex::new(Figure::default()));
            let (mut src, from) = tokio::io::duplex(64 << 10);
            let (to, mut keep) = tokio::io::duplex(64 << 10);
            let feed = tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(500)).await; src.write_all(&[b'a'; 2048]).await.unwrap(); src.shutdown().await.unwrap(); });
            let drain = tokio::spawn(async move { let mut b = [0u8; 4096]; while keep.read(&mut b).await.unwrap() > 0 {} });
            pump(from, to, READ, Some(Meter::new(answer.clone(), None)), None).await.unwrap();
            feed.await.unwrap(); drain.await.unwrap();
            assert_eq!(answer.lock().unwrap().bps(Instant::now()), None, "a 2 KB answer after half a second is no slow line");

            let thought = Arc::new(Mutex::new(Figure::default()));
            let (mut src, from) = tokio::io::duplex(1 << 20);
            let (to, mut keep) = tokio::io::duplex(64 << 10);
            let feed = tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(300)).await; src.write_all(&vec![b'b'; 700 << 10]).await.unwrap(); src.shutdown().await.unwrap(); });
            let drain = tokio::spawn(async move { let mut b = [0u8; 16 << 10]; while keep.read(&mut b).await.unwrap() > 0 {} });
            pump(from, to, READ, Some(Meter::new(thought.clone(), None)), None).await.unwrap();
            feed.await.unwrap(); drain.await.unwrap();
            assert_eq!(thought.lock().unwrap().bps(Instant::now()), None, "the wait before the first byte is not the line");

            // A slow stream shorter than 512 KB is still not enough to call a sustained rate.
            let short = Arc::new(Mutex::new(Figure::default()));
            let (mut src, from) = tokio::io::duplex(64 << 10);
            let (to, mut keep) = tokio::io::duplex(64 << 10);
            let feed = tokio::spawn(async move {
                for _ in 0..12 { src.write_all(&[b'c'; 16 << 10]).await.unwrap(); tokio::time::sleep(Duration::from_millis(30)).await; }
                src.shutdown().await.unwrap();
            });
            let drain = tokio::spawn(async move { let mut b = [0u8; 16 << 10]; while keep.read(&mut b).await.unwrap() > 0 {} });
            pump(from, to, READ, Some(Meter::new(short.clone(), None)), None).await.unwrap();
            feed.await.unwrap(); drain.await.unwrap();
            assert_eq!(short.lock().unwrap().bps(Instant::now()), None, "176 KB is not a sustained figure");
        });
    }

    /// A reader draining buffered data with writes under HELD still holds up the player, not the line.
    #[test]
    fn a_buffered_drain_with_short_writes_is_not_a_fast_line() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let fig = Arc::new(Mutex::new(Figure::default()));
            let (mut src, from) = tokio::io::duplex(1 << 20);
            let (to, mut drained) = tokio::io::duplex(16 << 10);
            let writer = tokio::spawn(async move {
                src.write_all(&vec![b'x'; 700 << 10]).await.unwrap();
                for _ in 0..10 { src.write_all(&[b'y'; 8 << 10]).await.unwrap(); tokio::time::sleep(Duration::from_millis(30)).await; }
                src.shutdown().await.unwrap();
            });
            let reader = tokio::spawn(async move {
                let mut b = [0u8; 16 << 10];
                let mut seen = 0usize;
                while let Ok(n) = drained.read(&mut b).await {
                    if n == 0 { break; }
                    seen += n;
                    if seen % (64 << 10) == 0 { tokio::time::sleep(Duration::from_millis(5)).await; }
                }
            });
            pump(from, to, CHUNK, Some(Meter::new(fig.clone(), None)), None).await.unwrap();
            writer.await.unwrap(); reader.await.unwrap();
            let got = fig.lock().unwrap().bps(Instant::now());
            assert!(got.is_none_or(|b| b < 5_000_000), "short buffered writes are not a fast line: {got:?}");
        });
    }

    /// Unreachable and stale rates are pruned; live recent ones stay.
    #[test]
    fn only_live_recent_rates_are_kept() {
        let now = Instant::now();
        let mk = || { let f = Arc::new(Mutex::new(Figure::default())); f.lock().unwrap().add(now, 1_000_000, Duration::from_secs(1)); f };
        let mut rates = HashMap::from([("home".to_string(), mk()), ("from:old".to_string(), mk()), ("gone".to_string(), mk())]);
        prune_rates(&mut rates, |d| d == "home", now + Duration::from_secs(1));
        assert_eq!(rates.keys().collect::<Vec<_>>(), ["home"], "unreachable figures go");

        prune_rates(&mut rates, |d| d == "home", now + FIGURE);
        assert!(rates.is_empty(), "a stale figure goes");
    }

    /// Small packets in quick bursts still add up to the real rate.
    #[test]
    fn quick_bursts_still_make_a_rate() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let fig = Arc::new(Mutex::new(Figure::default()));
            let (mut src, from) = tokio::io::duplex(1200);
            let (to, mut keep) = tokio::io::duplex(64 << 10);
            let feed = tokio::spawn(async move {
                for _ in 0..80 {
                    for _ in 0..8 { src.write_all(&[b'x'; 1200]).await.unwrap(); tokio::task::yield_now().await; }
                    tokio::time::sleep(Duration::from_millis(8)).await;
                }
                src.shutdown().await.unwrap();
            });
            let drain = tokio::spawn(async move { let mut b = [0u8; 16 << 10]; while keep.read(&mut b).await.unwrap() > 0 {} });
            let began = Instant::now();
            pump(from, to, READ, Some(Meter::new(fig.clone(), None)), None).await.unwrap();
            // 9.6 Mbit/s when the sleeps are as long as asked for; a busy machine really sends more slowly.
            let real = 80.0 * 8.0 * 1200.0 * 8.0 / began.elapsed().as_secs_f64();
            feed.await.unwrap(); drain.await.unwrap();
            let got = fig.lock().unwrap().bps(Instant::now()).expect("bursts make a sustained figure") as f64;
            assert!(got > real * 0.42 && got < real * 2.6, "close to {real:.0} bit/s: {got:.0}");
        });
    }

    /// A write held over 20 ms means the player is full; the buffered burst after it is not counted.
    #[test]
    fn a_held_write_is_not_a_fast_line() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let fig = Arc::new(Mutex::new(Figure::default()));
            let (mut src, from) = tokio::io::duplex(2 << 20);
            let (to, mut drained) = tokio::io::duplex(1024);
            let (ready_tx, ready) = tokio::sync::oneshot::channel();
            let writer = tokio::spawn(async move {
                src.write_all(&vec![b'x'; 1 << 20]).await.unwrap();
                // The trickle starts only after the reader has taken the burst, so none queues behind it and is dropped as buffered.
                let _ = ready.await;
                for _ in 0..60 { src.write_all(&[b'y'; 16 << 10]).await.unwrap(); tokio::time::sleep(Duration::from_millis(12)).await; }
                src.shutdown().await.unwrap();
            });
            let reader = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(40)).await;
                let mut b = [0u8; 64 << 10];
                let (mut seen, mut ready) = (0usize, Some(ready_tx));
                while let Ok(n) = drained.read(&mut b).await {
                    if n == 0 { break; }
                    seen += n;
                    if seen >= 1 << 20 { if let Some(tx) = ready.take() { let _ = tx.send(()); } }
                }
            });
            pump(from, to, CHUNK, Some(Meter::new(fig.clone(), None)), None).await.unwrap();
            writer.await.unwrap(); reader.await.unwrap();
            let got = fig.lock().unwrap().bps(Instant::now()).expect("the trickle after the hold is measured");
            assert!(got < 20_000_000, "buffered data after a held write is not counted: {got}");
        });
    }

    /// A kept-alive connection pauses before each answer; neither pause nor thinking is the line.
    #[test]
    fn pauses_before_answers_are_not_line_rates() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let fig = Arc::new(Mutex::new(Figure::default()));
            let activity = Arc::new(Activity::default());
            let (mut client_req, up_req) = tokio::io::duplex(64);
            let (up_peer, mut server_req) = tokio::io::duplex(64);
            let (mut server_ans, down_ans) = tokio::io::duplex(1 << 20);
            let (client_ans, down_peer) = tokio::io::duplex(64 << 10);
            let up = tokio::spawn(pump(up_req, up_peer, READ, None, Some(activity.clone())));
            let down = tokio::spawn(pump(down_ans, down_peer, READ, Some(Meter::new(fig.clone(), Some(activity.clone()))), None));
            let drain = tokio::spawn(async move { let mut b = [0u8; 16 << 10]; let mut r = client_ans; while r.read(&mut b).await.unwrap() > 0 {} });
            let server = tokio::spawn(async move {
                for _ in 0..2 {
                    let mut b = [0u8; 1];
                    if server_req.read(&mut b).await.unwrap() == 0 { break; }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    server_ans.write_all(&vec![b'z'; 600 << 10]).await.unwrap();
                }
                server_ans.shutdown().await.unwrap();
            });
            let client = tokio::spawn(async move {
                client_req.write_all(b"q").await.unwrap();
                tokio::time::sleep(Duration::from_millis(400)).await;
                client_req.write_all(b"q").await.unwrap();
                tokio::time::sleep(Duration::from_millis(400)).await;
                client_req.shutdown().await.unwrap();
            });
            up.await.unwrap().unwrap(); down.await.unwrap().unwrap();
            server.await.unwrap(); client.await.unwrap(); drain.await.unwrap();
            assert_eq!(fig.lock().unwrap().bps(Instant::now()), None, "a pause before each answer is not a slow line");
        });
    }

    /// A failure one way ends both ways at once; a clean end does not.
    #[test]
    fn either_way_failing_ends_both() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let failed = both(std::future::pending::<std::io::Result<u64>>(), async { Err(std::io::Error::new(std::io::ErrorKind::Other, "gone")) });
            let got = tokio::time::timeout(Duration::from_millis(200), failed).await.expect("the other way was left hanging");
            assert!(got.is_err());
            let clean = both(async { Ok(5) }, async { Ok(3) });
            assert_eq!(clean.await.unwrap(), (5, 3));
        });
    }

    /// The best sustained stretch of the last five minutes is kept, old ones go.
    #[test]
    fn the_best_recent_figure_is_kept() {
        let now = Instant::now();
        let mut f = Figure::default();
        f.add(now, 1_000_000, Duration::from_secs(1));
        f.add(now, 200_000, Duration::from_secs(1));
        assert_eq!(f.bps(now), Some(8_000_000));
        let later = now + FIGURE;
        assert_eq!(f.bps(later), None, "five minutes on, the old stretch says nothing");
    }

    /// A slow line picks the smaller copy at home; a fast one and an unknown one change nothing.
    #[test]
    fn a_slow_line_picks_a_copy_that_fits() {
        let rows = vec![json!({ "key": "big", "size": 8_000_000_000u64 }), json!({ "key": "small", "size": 1_000_000_000u64 })];
        let hour = Some(3600.0);
        assert_eq!(choice(&rows, Some(5_000_000), hour), Some(1), "8 GB over an hour needs 17.8 Mbit/s, 1 GB needs 2.3");
        assert_eq!(choice(&rows, Some(1_000_000), hour), None, "nothing fits: the first stays");
        assert_eq!(choice(&rows, Some(50_000_000), hour), None, "a fast line keeps the first");
        assert_eq!(choice(&rows, None, hour), None, "an unknown line changes nothing");
        assert!(fits(20_000_000, 8_000_000_000, 3600.0) && !fits(10_000_000, 8_000_000_000, 3600.0));
    }

    /// A buffered burst drained by sub-millisecond writes leaves no bytes behind, so the slow line after it is not fast.
    #[test]
    fn a_sub_millisecond_buffered_drain_does_not_make_a_fast_line() {
        let fig = Arc::new(Mutex::new(Figure::default()));
        let mut m = Meter::new(fig.clone(), None);
        for _ in 0..16 {
            m.read(64 << 10, Duration::ZERO);
            m.wrote(Duration::from_micros(50), Duration::ZERO);
        }
        for _ in 0..64 {
            m.read(8 << 10, Duration::from_millis(30));
            m.wrote(Duration::from_micros(50), Duration::from_millis(30));
        }
        let got = fig.lock().unwrap().bps(Instant::now()).expect("the slow trickle is measured");
        assert!(got > 1_500_000 && got < 4_000_000, "the 1 MiB buffer is not part of the trickle's rate: {got}");
    }

    /// A live request whose stale figure was pruned puts it back when it records a new stretch.
    #[test]
    fn a_pruned_stale_figure_comes_back_when_its_request_records_a_stretch() {
        with_line_for_test("home", None, || {
            let fig = Arc::new(Mutex::new(Figure::default()));
            let at = Instant::now();
            fig.lock().unwrap().samples.push_back(Sample { at, bps: 1_000_000 });
            with(|s| {
                s.rates.insert("home".into(), fig.clone());
                prune_rates(&mut s.rates, |d| d == "home", at + FIGURE + Duration::from_secs(1));
            });
            assert!(!with(|s| s.rates.contains_key("home")), "the stale figure is pruned while the line stays live");
            let mut m = Meter::for_device(fig.clone(), None, "home");
            m.read(0, Duration::ZERO);
            m.read(1 << 20, Duration::from_millis(300));
            assert!(with(|s| s.rates.get("home").is_some_and(|held| Arc::ptr_eq(held, &fig))), "the live request reattaches its figure");
            let got = with(|s| s.rates.get_mut("home").and_then(|f| f.lock().unwrap_or_else(|e| e.into_inner()).bps(Instant::now())));
            assert!(got.is_some_and(|b| b > 20_000_000), "the new stretch is reported for the line: {got:?}");
        });
    }

    /// A live line's empty or recent figure survives pruning; a closed line's and a stale one go.
    #[test]
    fn a_live_empty_or_recent_figure_survives_pruning() {
        let now = Instant::now();
        let empty = Arc::new(Mutex::new(Figure::default()));
        let recent = Arc::new(Mutex::new(Figure::default()));
        recent.lock().unwrap().add(now, 1_000_000, Duration::from_secs(1));
        let mut rates = HashMap::from([("live-empty".to_string(), empty.clone()), ("live-recent".to_string(), recent.clone())]);
        prune_rates(&mut rates, |d| d == "live-empty" || d == "live-recent", now + Duration::from_secs(1));
        assert!(rates.contains_key("live-empty") && rates.contains_key("live-recent"), "a live line's entry stays while a request fills it");
        let held = rates["live-empty"].clone();
        held.lock().unwrap().add(now + Duration::from_secs(2), 2_000_000, Duration::from_secs(1));
        prune_rates(&mut rates, |d| d == "live-empty" || d == "live-recent", now + Duration::from_secs(3));
        assert!(Arc::ptr_eq(&rates["live-empty"], &held), "the request's figure is still the map's");
        assert_eq!(rates["live-empty"].lock().unwrap().bps(now + Duration::from_secs(3)), Some(16_000_000));

        prune_rates(&mut rates, |_| false, now + Duration::from_secs(3));
        assert!(rates.is_empty(), "a closed line's figure goes");
        let stale = Arc::new(Mutex::new(Figure::default()));
        stale.lock().unwrap().add(now, 1_000_000, Duration::from_secs(1));
        let mut rates = HashMap::from([("live-stale".to_string(), stale)]);
        prune_rates(&mut rates, |_| true, now + FIGURE);
        assert!(rates.is_empty(), "a stale figure goes even on a live line");
    }

    /// A line with a request in flight, or bytes still moving, stays; an idle old one is closed.
    #[test]
    fn a_line_in_use_or_moving_is_not_retired() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (home, out) = (here().await, here().await);
            let addr = home.addr();
            let keep = tokio::spawn(async move { if let Some(i) = home.accept().await { if let Ok(c) = i.await { let _ = c.closed().await; } } });
            let c = out.connect(addr, WEB).await.unwrap();
            let activity = Arc::new(Activity::default());
            *activity.last.lock().unwrap() = Instant::now() - STILL * 2;
            let mut state = State::default();
            state.lines.insert("busy".into(), Line { id: 1, conn: c.clone(), active: 1, activity: activity.clone() });
            assert!(!sweep(&mut state, Instant::now()) && state.lines.contains_key("busy"), "a request in flight keeps the line");
            state.lines.get_mut("busy").unwrap().active = 0;
            activity.touch();
            assert!(!sweep(&mut state, Instant::now()) && state.lines.contains_key("busy"), "recent bytes keep the line");
            *activity.last.lock().unwrap() = Instant::now() - STILL * 2;
            assert!(sweep(&mut state, Instant::now()) && state.lines.is_empty(), "an idle old line goes");
            assert!(c.close_reason().is_some(), "and is closed");
            keep.abort();
        });
    }

    /// One request's bytes over a TCP connection and a pair of in-memory stream ends.
    async fn exchange_over(limit: Duration, chunks: usize, gap: Duration) -> std::io::Result<(u64, u64)> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut player = listener.accept().await.unwrap().0;
        let (send, mut sent) = tokio::io::duplex(64 << 10);
        let (mut feed, recv) = tokio::io::duplex(64 << 10);
        let feeder = tokio::spawn(async move {
            for _ in 0..chunks { tokio::time::sleep(gap).await; if feed.write_all(&[b'x'; 1024]).await.is_err() { return; } }
            let _ = feed.shutdown().await;
        });
        let drain = tokio::spawn(async move { let mut b = [0u8; 4096]; while sent.read(&mut b).await.unwrap_or(0) > 0 {} });
        // The player has asked and only listens now; its end stays open for the answer.
        let _ = player.shutdown().await;
        let out = exchange(send, recv, client, Arc::new(Mutex::new(Figure::default())), Arc::new(Activity::default()), None, limit).await;
        feeder.abort();
        drain.abort();
        out
    }

    /// A transfer that stops moving is ended at the stall limit; a slow one with bytes arriving keeps going.
    #[test]
    fn a_stalled_transfer_ends_but_a_slow_healthy_one_does_not() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let started = Instant::now();
            let stalled = exchange_over(Duration::from_millis(80), 1, Duration::from_millis(400)).await;
            assert!(matches!(stalled, Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut), "{stalled:?}");
            assert!(started.elapsed() < Duration::from_millis(300), "ended at the stall limit, not the late byte: {:?}", started.elapsed());
            let healthy = exchange_over(Duration::from_millis(400), 40, Duration::from_millis(20)).await;
            assert_eq!(healthy.unwrap().1, 40 * 1024, "bytes every 20 ms keep the transfer going past the limit");
        });
    }

    /// A paused player takes nothing for longer than the limit; when it goes on, the film is whole.
    #[test]
    fn a_player_paused_past_the_limit_goes_on_with_every_byte() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            const ALL: usize = 24 << 20;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let ours = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
            let mut player = listener.accept().await.unwrap().0;
            let (send, _sent) = tokio::io::duplex(64 << 10);
            let (mut feed, recv) = tokio::io::duplex(64 << 10);
            tokio::spawn(async move { let _ = feed.write_all(&vec![7u8; ALL]).await; let _ = feed.shutdown().await; });
            let moved = tokio::spawn(exchange(send, recv, ours, Arc::new(Mutex::new(Figure::default())), Arc::new(Activity::default()), None, Duration::from_millis(400)));
            let _ = player.shutdown().await;
            tokio::time::sleep(Duration::from_millis(1600)).await;
            assert!(!moved.is_finished(), "a paused film is not a stalled one");
            let mut got = Vec::new();
            player.read_to_end(&mut got).await.unwrap();
            assert_eq!((got.len(), moved.await.unwrap().unwrap().1), (ALL, ALL as u64));
        });
    }

    /// An introduction belongs to the account device and sign-in that made it, not just to an endpoint id.
    #[test]
    fn an_introduction_belongs_to_the_device_and_sign_in_that_made_it() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let end = here().await;
            let id = end.id();
            let owner: Owner = ("me".into(), [7; 32]);
            let other: Owner = ("other".into(), [8; 32]);
            with(|s| s.known.insert(id, Known { device: "phone".into(), owner: owner.clone(), at: Instant::now() }));
            assert!(admitted(id, Some(&owner), |d| d == "phone").is_some(), "the device and sign-in it was given to");
            with(|s| s.known.insert(id, Known { device: "phone".into(), owner: owner.clone(), at: Instant::now() }));
            assert!(admitted(id, Some(&other), |_| true).is_none(), "another sign-in doesn't inherit it");
            assert!(!with(|s| s.known.contains_key(&id)), "and the stale introduction is dropped");
            with(|s| s.known.insert(id, Known { device: "phone".into(), owner: owner.clone(), at: Instant::now() }));
            assert!(admitted(id, Some(&owner), |d| d != "phone").is_none(), "a device off the roster is refused");
            with(|s| s.known.remove(&id));
        });
    }

    /// Removing a device closes its live tunnel and forgets its introduction.
    #[test]
    fn removing_a_device_revokes_its_introduction_and_ends_its_tunnel() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (home, out) = (here().await, here().await);
            let addr = home.addr();
            let id = out.id();
            let accept = tokio::spawn(async move { home.accept().await.unwrap().await.unwrap() });
            let c_out = out.connect(addr, WEB).await.unwrap();
            let c_home = accept.await.unwrap();
            let owner: Owner = ("me".into(), [7; 32]);
            let device = "away-revoke-phone";
            let conn_id = NEXT_CARRIED.fetch_add(1, Ordering::SeqCst);
            with(|s| {
                s.known.insert(id, Known { device: device.into(), owner: owner.clone(), at: Instant::now() });
                s.carried.push(Carried { id: conn_id, endpoint: id, conn: c_home.clone(), device: device.into(), owner });
            });
            revoked(&[device.to_string()]);
            assert!(!with(|s| s.known.contains_key(&id)), "the introduction is gone");
            assert!(!with(|s| s.carried.iter().any(|c| c.id == conn_id)), "the live tunnel is gone");
            assert!(c_home.close_reason().is_some(), "the tunnel is closed");
            let _ = tokio::time::timeout(Duration::from_secs(2), c_home.closed()).await;
            c_out.close(0u8.into(), b"");
        });
    }

    /// A new sign-in clears old introductions, carried connections and outgoing lines.
    #[test]
    fn a_new_sign_in_clears_old_introductions_tunnels_and_lines() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (home, out) = (here().await, here().await);
            let addr = home.addr();
            let id = out.id();
            let accept = tokio::spawn(async move { home.accept().await.unwrap().await.unwrap() });
            let c_out = out.connect(addr, WEB).await.unwrap();
            let c_home = accept.await.unwrap();
            let owner: Owner = ("me".into(), [7; 32]);
            let mut state = State::default();
            state.known.insert(id, Known { device: "phone".into(), owner: owner.clone(), at: Instant::now() });
            state.carried.push(Carried { id: 1, endpoint: id, conn: c_home.clone(), device: "phone".into(), owner });
            state.lines.insert("home".into(), Line { id: 1, conn: c_out.clone(), active: 0, activity: Arc::new(Activity::default()) });
            state.doors.insert("home".into(), 23456);
            clear_account(&mut state);
            assert!(state.known.is_empty() && state.carried.is_empty() && state.lines.is_empty() && state.doors.is_empty());
            assert!(c_home.close_reason().is_some() && c_out.close_reason().is_some(), "both tunnels are closed");
        });
    }

    /// A request carried in reaches local HTTP with its account device identity, and forgets it afterwards.
    #[test]
    fn a_carried_request_carries_its_account_device() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (home, out) = (here().await, here().await);
            let addr = home.addr();
            let device = "away-carried-device";
            tokio::spawn(async move { let c = home.accept().await.unwrap().await.unwrap(); carry(c, port, "away-carried-device".into(), || true).await; });
            let server = tokio::spawn(async move {
                let (mut s, from) = listener.accept().await.unwrap();
                let mut b = [0u8; 4];
                let n = s.read(&mut b).await.unwrap();
                let who = carried_device(from);
                let _ = s.write_all(&b[..n]).await;
                who
            });
            let c = out.connect(addr, WEB).await.unwrap();
            let (mut s, mut r) = c.open_bi().await.unwrap();
            s.write_all(b"ping").await.unwrap();
            s.finish().unwrap();
            assert_eq!(r.read_to_end(4).await.unwrap().as_slice(), b"ping");
            assert_eq!(server.await.unwrap().as_deref(), Some(device), "the local HTTP connection knows its account device");
            for _ in 0..50 {
                if !with(|s| s.players.values().any(|d| d.as_str() == device)) { break; }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(!with(|s| s.players.values().any(|d| d.as_str() == device)), "the identity goes when the transfer does");
            c.close(0u8.into(), b"");
        });
    }

}
