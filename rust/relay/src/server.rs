//! The listener: who may connect, how many, and which of the three paths a connection is for. What each kind of
//! connection then does is in `session`.
use crate::limits::Limits;
use crate::room;
use crate::session::{self, Hub, Ws};
use crate::wire::{room_id_ok, MAX_BINARY, MAX_CONTROL};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use tokio::time::{interval, sleep, timeout, MissedTickBehavior};
use tokio_tungstenite::accept_hdr_async_with_config;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

pub struct Config {
    pub limits: Arc<Limits>,
    /// Origins a browser may watch from, exactly as the browser sends them (`https://example.org`).
    pub origins: Vec<String>,
    /// Connections in all, and from one address.
    pub max_conns: usize,
    pub max_per_addr: u32,
    pub max_rooms: usize,
    pub room: room::Config,
    /// How long a connection may take to say what it is.
    pub handshake: Duration,
    /// How long a connection may say nothing at all (pings count).
    pub idle: Duration,
    /// How long a room is kept when its host's line has dropped.
    pub grace: Duration,
}

impl Config {
    pub fn new(limits: Arc<Limits>, origins: Vec<String>) -> Config {
        Config {
            limits,
            origins,
            max_conns: 2000,
            max_per_addr: 50,
            max_rooms: 200,
            room: room::Config::default(),
            handshake: Duration::from_secs(10),
            idle: Duration::from_secs(60),
            grace: Duration::from_secs(60),
        }
    }
}

pub(crate) struct App {
    pub cfg: Config,
    pub rooms: Mutex<HashMap<String, Arc<Hub>>>,
    per_addr: Mutex<HashMap<IpAddr, u32>>,
    pub shutdown: watch::Receiver<bool>,
    start: Instant,
}

impl App {
    pub fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
}

/// One connection counted against its address; given back when dropped.
pub(crate) struct AddrGuard {
    app: Arc<App>,
    ip: IpAddr,
}

impl Drop for AddrGuard {
    fn drop(&mut self) {
        let mut m = session::lock(&self.app.per_addr);
        if let Some(n) = m.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                m.remove(&self.ip);
            }
        }
    }
}

enum Route {
    Host { plan: usize, addr: AddrGuard },
    Watch { room: String, addr: AddrGuard },
}

fn deny(code: u16, why: &str) -> ErrorResponse {
    let mut r = ErrorResponse::new(Some(why.to_string()));
    if let Ok(s) = StatusCode::from_u16(code) {
        *r.status_mut() = s;
    }
    r
}

/// The address the connection really comes from: the peer's, or, when that is the proxy in front on this machine, the
/// last address the proxy added to X-Forwarded-For. Used only to count connections; it is never logged.
fn client_ip(req: &Request, peer: IpAddr) -> IpAddr {
    if !peer.is_loopback() {
        return peer;
    }
    req.headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(peer)
}

impl App {
    fn addr_guard(self: &Arc<Self>, ip: IpAddr) -> Option<AddrGuard> {
        let mut m = session::lock(&self.per_addr);
        let n = m.entry(ip).or_insert(0);
        if *n >= self.cfg.max_per_addr {
            return None;
        }
        *n += 1;
        Some(AddrGuard { app: self.clone(), ip })
    }

    fn route(self: &Arc<Self>, req: &Request, peer: IpAddr) -> Result<Route, ErrorResponse> {
        let addr = self.addr_guard(client_ip(req, peer)).ok_or_else(|| deny(429, "busy"))?;
        let path = req.uri().path();
        if path == "/v1/host" {
            let key = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .ok_or_else(|| deny(401, "key"))?;
            let plan = self.cfg.limits.authorise(key.trim()).ok_or_else(|| deny(401, "key"))?;
            Ok(Route::Host { plan, addr })
        } else if let Some(id) = path.strip_prefix("/v1/watch/") {
            if !room_id_ok(id) {
                return Err(deny(404, "room"));
            }
            let origin = req.headers().get("origin").and_then(|v| v.to_str().ok());
            if !origin.map_or(false, |o| self.cfg.origins.iter().any(|a| a == o)) {
                return Err(deny(403, "origin"));
            }
            Ok(Route::Watch { room: id.to_string(), addr })
        } else {
            Err(deny(404, "path"))
        }
    }
}

enum Target {
    Health,
    Host,
    Watch,
    Other,
}

/// Looks at the start of the request without taking it, to know what the connection is for before the handshake
/// (a viewer may send only small messages, and /health is plain HTTP, not a WebSocket).
async fn sniff(stream: &TcpStream) -> io::Result<Target> {
    let mut buf = [0u8; 32];
    loop {
        let n = stream.peek(&mut buf).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let s = &buf[..n];
        if n >= 16 || s.contains(&b'\n') {
            return Ok(if s.starts_with(b"GET /health") {
                Target::Health
            } else if s.starts_with(b"GET /v1/host") {
                Target::Host
            } else if s.starts_with(b"GET /v1/watch/") {
                Target::Watch
            } else {
                Target::Other
            });
        }
        sleep(Duration::from_millis(10)).await;
    }
}

async fn health(mut s: TcpStream, wait: Duration) {
    let mut buf = [0u8; 2048];
    let mut got = 0;
    let _ = timeout(wait, async {
        loop {
            match s.read(&mut buf[got..]).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    got += n;
                    if buf[..got].windows(4).any(|w| w == b"\r\n\r\n") || got == buf.len() {
                        break;
                    }
                }
            }
        }
    })
    .await;
    let body = format!("{{\"ok\":true,\"version\":\"{}\"}}", env!("CARGO_PKG_VERSION"));
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = timeout(wait, async {
        let _ = s.write_all(head.as_bytes()).await;
        let _ = s.write_all(body.as_bytes()).await;
        let _ = s.shutdown().await;
    })
    .await;
}

fn ws_config(most: usize) -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(most))
        .max_frame_size(Some(most))
        .max_write_buffer_size(MAX_BINARY + (1 << 20))
}

async fn connection(app: Arc<App>, stream: TcpStream, peer: SocketAddr, _permit: OwnedSemaphorePermit) {
    let target = match timeout(app.cfg.handshake, sniff(&stream)).await {
        Ok(Ok(t)) => t,
        _ => return,
    };
    let config = match target {
        Target::Health => return health(stream, app.cfg.handshake).await,
        Target::Other => return,
        Target::Host => ws_config(MAX_BINARY),
        Target::Watch => ws_config(MAX_CONTROL),
    };
    let slot: Arc<Mutex<Option<Route>>> = Arc::new(Mutex::new(None));
    let callback = {
        let app = app.clone();
        let slot = slot.clone();
        let ip = peer.ip();
        move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
            let route = app.route(req, ip)?;
            *session::lock(&slot) = Some(route);
            Ok(resp)
        }
    };
    let ws: Ws = match timeout(app.cfg.handshake, accept_hdr_async_with_config(stream, callback, Some(config))).await {
        Ok(Ok(ws)) => ws,
        _ => return,
    };
    let route = session::lock(&slot).take();
    match route {
        Some(Route::Host { plan, addr }) => session::host(app, ws, plan, addr).await,
        Some(Route::Watch { room, addr }) => session::viewer(app, ws, room, addr).await,
        None => {}
    }
}

/// Serves until `shutdown` changes, then waits a few seconds for connections to finish and writes the counts.
pub async fn serve(listener: TcpListener, cfg: Config, shutdown: watch::Receiver<bool>) {
    let limits = cfg.limits.clone();
    let most = cfg.max_conns;
    let app = Arc::new(App { cfg, rooms: Mutex::new(HashMap::new()), per_addr: Mutex::new(HashMap::new()), shutdown: shutdown.clone(), start: Instant::now() });
    let conns = Arc::new(Semaphore::new(most));
    {
        let (limits, app, mut sd) = (limits.clone(), app.clone(), shutdown.clone());
        tokio::spawn(async move {
            let mut t = interval(Duration::from_secs(10));
            t.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = t.tick() => limits.maybe_save(app.now_ms()),
                    _ = sd.changed() => break,
                }
            }
        });
    }
    let mut sd = shutdown;
    loop {
        tokio::select! {
            r = listener.accept() => {
                let (stream, peer) = match r {
                    Ok(x) => x,
                    Err(_) => {
                        sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                // Over the cap in all: refuse by closing, which costs nothing.
                let Ok(permit) = conns.clone().try_acquire_owned() else { continue };
                tokio::spawn(connection(app.clone(), stream, peer, permit));
            }
            _ = sd.changed() => break,
        }
    }
    drop(listener);
    let _ = timeout(Duration::from_secs(5), conns.acquire_many(most as u32)).await;
    limits.save(app.now_ms());
}
