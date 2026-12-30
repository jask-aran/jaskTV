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
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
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
/// So many requests of one device are served at once.
const AT_ONCE: usize = 24;

#[derive(Default)]
struct State {
    end: Option<Endpoint>,
    /// Doors to other devices, by device: their ports.
    doors: HashMap<String, u16>,
    lines: HashMap<String, (Connection, Instant)>,
    /// The keys that were introduced, and when each was last of use.
    known: HashMap<EndpointId, Instant>,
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
    let (send, recv) = line.open_bi().await.map_err(|e| e.to_string())?;
    let mut far = tokio::io::join(recv, send);
    let _ = tokio::io::copy_bidirectional_with_sizes(&mut tcp, &mut far, 16 << 10, 64 << 10).await;
    with(|s| if let Some(l) = s.lines.get_mut(device) { l.1 = Instant::now(); });
    Ok(())
}

/// The connection to `device`: the one there is, or a new one.
async fn line(core: &Arc<Core>, device: &str) -> Result<Connection, String> {
    // One at a time, or the first page would make as many as it has pictures.
    static MAKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = MAKING.lock().await;
    if let Some(c) = with(|s| s.lines.get(device).filter(|(c, _)| c.close_reason().is_none()).map(|(c, _)| c.clone())) { return Ok(c); }
    let end = endpoint(core).await?;
    let mine = json!({ "addr": end.addr() });
    let (c, d) = (core.clone(), device.to_string());
    let got = tokio::task::spawn_blocking(move || c.lan.ask_with(&d, "/away", Some(&mine), WITHIN)).await.ok().flatten().ok_or("home isn't linked")?;
    let addr: EndpointAddr = serde_json::from_slice::<Value>(&got.body).ok().and_then(|v| serde_json::from_value(v["addr"].clone()).ok()).ok_or("home doesn't know this way")?;
    let new = end.connect(addr, WEB).await.map_err(|e| format!("no way home: {e}"))?;
    with(|s| s.lines.insert(device.to_string(), (new.clone(), Instant::now())));
    Ok(new)
}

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

/// Ends connections nobody used for a while, and with the last of them the rest.
async fn rest(end: Endpoint) {
    loop {
        tokio::time::sleep(STILL / 4).await;
        let over = with(|s| {
            s.lines.retain(|_, (c, at)| c.close_reason().is_none() && { let busy = at.elapsed() < STILL; if !busy { c.close(0u8.into(), b"still"); } busy });
            s.known.retain(|_, at| at.elapsed() < KNOWN);
            (s.lines.is_empty() && s.known.is_empty()).then(|| s.end = None).is_some()
        });
        if over { return end.close().await; }
    }
}

/// A device comes in: one that was introduced gets this server's own HTTP, which asks for the secret as it does at home.
async fn taken(core: Arc<Core>, incoming: iroh::endpoint::Incoming) {
    let Ok(Ok(c)) = tokio::time::timeout(WITHIN, async { incoming.await }).await else { return };
    let port = match core.link.share_port() { 0 if !core.link.in_app() => core.listen.rsplit_once(':').and_then(|(_, p)| p.parse().ok()).unwrap_or(0), p => p };
    let id = c.remote_id();
    if !introduced(&c) || port == 0 { return; }
    carry(c, port, move || with(|s| if let Some(k) = s.known.get_mut(&id) { *k = Instant::now(); })).await;
}

/// Whether whoever is at the other end was introduced; if not, it's closed.
fn introduced(c: &Connection) -> bool {
    let known = with(|s| s.known.contains_key(&c.remote_id()));
    if !known { c.close(1u8.into(), b"not introduced"); }
    known
}

/// Each stream of `c` is a request to the server on this device's `port`. `used`: called with every one.
async fn carry(c: Connection, port: u16, used: impl Fn()) {
    let room = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    while let Ok((send, recv)) = c.accept_bi().await {
        used();
        let room = room.clone();
        tokio::spawn(async move {
            let Ok(_seat) = room.acquire_owned().await else { return };
            let Ok(mut web) = TcpStream::connect(("127.0.0.1", port)).await else { return };
            let _ = web.set_nodelay(true);
            let mut far = tokio::io::join(recv, send);
            let _ = tokio::io::copy_bidirectional_with_sizes(&mut far, &mut web, 16 << 10, 64 << 10).await;
        });
    }
}

/// A linked device of this account asks to be let in, and says which key it goes by.
pub(crate) fn asked(body: Option<&Value>) -> Option<Value> {
    let core = CORE.lock().unwrap().upgrade()?;
    if !core.link.serves() { return None; }
    let addr: EndpointAddr = serde_json::from_value(body?["addr"].clone()).ok()?;
    let end = runtime()?.block_on(endpoint(&core)).inspect_err(|e| eprintln!("away: {e}")).ok()?;
    with(|s| s.known.insert(addr.id, Instant::now()));
    Some(json!({ "addr": end.addr() }))
}

/// Devices reached this way now: whether straight or by a relay, and how fast it has been.
pub(crate) fn state() -> Value {
    let s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let rows: Vec<Value> = s.iter().flat_map(|s| &s.lines).filter(|(_, (c, _))| c.close_reason().is_none()).map(|(d, (c, _))| {
        let p = c.paths();
        let on = p.iter().find(|p| p.is_selected());
        json!({ "device": d, "straight": on.as_ref().is_some_and(|p| !p.is_relay()), "ms": on.map(|p| p.rtt().as_millis() as u64) })
    }).collect();
    json!(rows)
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
            tokio::spawn(async move { let c = home.accept().await.unwrap().await.unwrap(); carry(c, port, || {}).await; });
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
            with(|s| s.known.insert(friend.id(), Instant::now()));
            let ids = tokio::spawn(async move { let mut let_in = vec![]; for _ in 0..2 { let c = home.accept().await.unwrap().await.unwrap(); let known = introduced(&c); let_in.push(known); if known { c.closed().await; } } let_in });
            let c = friend.connect(addr.clone(), WEB).await.unwrap(); c.close(0u8.into(), b"");
            let c = stranger.connect(addr, WEB).await.unwrap();
            let why = c.closed().await;
            assert!(matches!(&why, iroh::endpoint::ConnectionError::ApplicationClosed(e) if e.reason.as_ref() == b"not introduced"), "{why}");
            assert_eq!(ids.await.unwrap(), [true, false]);
            drop(home2);
            with(|s| s.known.clear());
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
}
