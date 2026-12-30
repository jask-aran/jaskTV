//! One film, one connection. Many providers allow an account a single connection and take up to twenty seconds to
//! notice that one has closed, so a player that drops its connection to jump somewhere is refused the next (509) while
//! the picture stands still. This asks for the file in pieces of about a second each: a jump finishes the piece it is
//! in and asks for another part of the file on the connection it already has. A server that closes after every answer
//! gets one long request instead, and a refused connection is asked for again soon and often.
//!
//! Every client's player reads through it: FFmpeg on the desktop (disk_cache.rs hooks, native/jp.c) and ExoPlayer on
//! Android (android.rs, Provider.kt). `read` never waits longer than a tenth of a second for data, so a player can give
//! up on a read (a skip, a close) without the connection being cut under it.
#![cfg_attr(not(any(windows, target_os = "android")), allow(dead_code))]

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// How long one `read` may wait for data.
const SLICE: Duration = Duration::from_millis(100);
/// A connection that says nothing for this long is dropped and made again.
const SILENT: Duration = Duration::from_secs(15);
const PIECE_MIN: u64 = 512 * 1024;
const PIECE_MAX: u64 = 16 * 1024 * 1024;
/// Each piece costs a round trip, so an undisturbed run gets pieces of this many seconds; a jump reads the rest of one.
const PIECE_JUMP: u64 = 8 * 1024 * 1024;
const PIECE_SECONDS: f64 = 3.0;
/// How long a busy provider is asked again before giving up: it can take twenty seconds to let go of a connection.
pub const BUSY_FOR: Duration = Duration::from_secs(30);
/// Other failures in a row before giving up.
const TRIES: u32 = 6;

/// What the app says it is to a provider.
pub const USER_AGENT: &str = "jaskTV/0.1 (Android)";

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Got {
    Bytes(usize),
    /// Nothing yet; ask again.
    Waiting,
    End,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Fail {
    /// The server can't give parts of a file: play it some other way.
    Unsupported,
    Status(u16),
    Network,
}

enum Wire { Plain(TcpStream), Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>) }

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self { Wire::Plain(s) => s.read(buf), Wire::Tls(s) => s.read(buf) }
    }
}
impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self { Wire::Plain(s) => s.write(buf), Wire::Tls(s) => s.write(buf) }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self { Wire::Plain(s) => s.flush(), Wire::Tls(s) => s.flush() }
    }
}

pub struct Conn { wire: Wire, origin: (bool, String), early: Vec<u8>, taken: usize, used: bool }

impl Conn {
    fn open(url: &Url) -> std::io::Result<Conn> {
        let mut last = std::io::Error::from(ErrorKind::NotFound);
        for addr in (url.host.as_str(), url.port).to_socket_addrs()? {
            match TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
                Ok(mut tcp) => {
                    let _ = tcp.set_nodelay(true);
                    tcp.set_read_timeout(Some(Duration::from_secs(8)))?;
                    tcp.set_write_timeout(Some(Duration::from_secs(8)))?;
                    let wire = if url.tls {
                        let name = rustls::pki_types::ServerName::try_from(url.host.clone()).map_err(std::io::Error::other)?;
                        let mut tls = rustls::ClientConnection::new(tls_config(), name).map_err(std::io::Error::other)?;
                        while tls.is_handshaking() { tls.complete_io(&mut tcp)?; }
                        tcp.set_read_timeout(Some(SLICE))?;
                        Wire::Tls(Box::new(rustls::StreamOwned::new(tls, tcp)))
                    } else {
                        tcp.set_read_timeout(Some(SLICE))?;
                        Wire::Plain(tcp)
                    };
                    return Ok(Conn { wire, origin: url.origin(), early: Vec::new(), taken: 0, used: false });
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// The body: first what came along with the headers.
    fn body(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.taken < self.early.len() {
            let n = buf.len().min(self.early.len() - self.taken);
            buf[..n].copy_from_slice(&self.early[self.taken..self.taken + n]);
            self.taken += n;
            return Ok(n);
        }
        self.wire.read(buf)
    }
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        Arc::new(rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions().expect("ring speaks TLS 1.2 and 1.3")
            .with_root_certificates(roots).with_no_client_auth())
    }).clone()
}

#[derive(Clone, Debug, PartialEq)]
struct Url { tls: bool, host: String, port: u16, authority: String, path: String }

impl Url {
    fn parse(s: &str) -> Option<Url> {
        let (scheme, rest) = s.split_once("://")?;
        let tls = match scheme.to_ascii_lowercase().as_str() { "http" => false, "https" => true, _ => return None };
        let rest = rest.split('#').next()?;
        let cut = rest.find(['/', '?']).unwrap_or(rest.len());
        let authority = &rest[..cut];
        // A login in the address would need a header of its own; the other way of playing knows how.
        if authority.is_empty() || authority.contains('@') || rest.contains(|c: char| c.is_ascii_control() || c == ' ') { return None; }
        let path = if rest[cut..].starts_with('/') { rest[cut..].to_string() } else { format!("/{}", &rest[cut..]) };
        let (host, port) = match authority.strip_prefix('[') {
            Some(v6) => { let (h, p) = v6.split_once(']')?; (h, p.strip_prefix(':')) }
            None => authority.split_once(':').map_or((authority, None), |(h, p)| (h, Some(p))),
        };
        let port = match port { Some(p) => p.parse().ok()?, None if tls => 443, None => 80 };
        Some(Url { tls, host: host.to_string(), port, authority: authority.to_string(), path })
    }

    fn join(&self, to: &str) -> Option<Url> {
        if to.contains("://") { return Url::parse(to); }
        let scheme = if self.tls { "https" } else { "http" };
        if let Some(rest) = to.strip_prefix("//") { return Url::parse(&format!("{scheme}://{rest}")); }
        if to.starts_with('/') { return Url::parse(&format!("{scheme}://{}{to}", self.authority)); }
        let folder = self.path.split('?').next()?.rsplit_once('/')?.0;
        Url::parse(&format!("{scheme}://{}{folder}/{to}", self.authority))
    }

    fn origin(&self) -> (bool, String) { (self.tls, format!("{}:{}", self.host, self.port)) }
}

enum Phase {
    /// No request out; the connection, if there is one, is ready for the next.
    Idle,
    /// Asked for `at..end`, no answer yet.
    Head { at: u64, end: u64, sent: Instant },
    Body { at: u64, end: u64, reusable: bool, began: Instant, from: u64 },
}

pub struct Remote {
    agent: String,
    url: Url,
    /// Where `url` led, asked directly from then on.
    found: Option<Url>,
    hops: u32,
    conn: Option<Conn>,
    phase: Phase,
    size: Option<u64>,
    /// The server closes after every answer: ask for everything from here on at once.
    closes: bool,
    piece: u64,
    /// Bytes a second, from the pieces so far.
    speed: f64,
    /// Since when it has said it is busy, and how long that is waited for.
    pub busy_since: Option<Instant>,
    pub patience: Duration,
    /// It was refused as busy since the last answer: the address it asks may have run out meanwhile.
    waited: bool,
    failures: u32,
    not_before: Option<Instant>,
    jumped: Option<Instant>,
    heard: Instant,
    pub connections: u32,
    pub jumps_kept: u32,
    /// Where the last request ended.
    asked_to: u64,
}

impl Remote {
    pub fn new(url: &str, agent: &str) -> Option<Remote> {
        Some(Remote { agent: agent.replace(['\r', '\n'], ""), url: Url::parse(url)?, found: None, hops: 0, conn: None, phase: Phase::Idle, size: None,
            closes: false, piece: PIECE_MIN * 2, speed: 0.0, busy_since: None, patience: BUSY_FOR, waited: false, failures: 0, not_before: None, jumped: None,
            heard: Instant::now(), connections: 0, jumps_kept: 0, asked_to: 0 })
    }

    /// Where the address is known to lead: asked directly, until that has run out and the address itself is asked again.
    pub fn leads_to(&mut self, to: &str) { self.found = Url::parse(to); }

    /// A connection another film was read on. For another server it is closed when this first asks.
    pub fn carry_on(&mut self, conn: Conn) { self.conn = Some(conn); self.connections += 1; }

    /// Reads what is left of the piece it is in, so the connection can carry another film. None when it can't, when that
    /// takes longer than `limit`, or once `wanted` says no.
    pub fn finish(mut self, limit: Duration, wanted: impl Fn() -> bool) -> Option<Conn> {
        let until = Instant::now() + limit;
        let mut waste = vec![0u8; 64 * 1024];
        while Instant::now() < until && wanted() {
            match self.phase {
                Phase::Idle => return self.conn.take().filter(|c| c.used && !self.closes),
                Phase::Head { .. } => { self.answer().ok()?; }
                Phase::Body { at, end, reusable, .. } => {
                    if !reusable { return None; }
                    let n = waste.len().min(usize::try_from(end - at).unwrap_or(usize::MAX));
                    self.take(&mut waste[..n]).ok()?;
                }
            }
        }
        None
    }

    pub fn size(&self) -> Option<u64> { self.size }

    /// Asks for `at` until the file's size is known; `Bytes(0)` once it is.
    pub fn head(&mut self, at: u64) -> Result<Got, Fail> {
        if self.size.is_none() && let Got::Waiting = self.step(at)? { return Ok(Got::Waiting); }
        Ok(if self.size.is_some() { Got::Bytes(0) } else { Got::Waiting })
    }

    /// Reads from `at`, which may be anywhere: carrying on is a plain read, elsewhere is a jump.
    pub fn read(&mut self, at: u64, buf: &mut [u8]) -> Result<Got, Fail> {
        if buf.is_empty() { return Ok(Got::Bytes(0)); }
        if self.size.is_some_and(|size| at >= size) { return Ok(Got::End); }
        if let Got::Waiting = self.step(at)? { return Ok(Got::Waiting); }
        let Phase::Body { end, .. } = self.phase else { return Ok(Got::Waiting) };
        let want = buf.len().min(usize::try_from(end - at).unwrap_or(usize::MAX));
        self.take(&mut buf[..want])
    }

    /// Moves towards a body that stands at `at`: `Bytes(0)` when it does.
    fn step(&mut self, at: u64) -> Result<Got, Fail> {
        let deadline = Instant::now() + SLICE;
        loop {
            if let Some(until) = self.not_before {
                let now = Instant::now();
                if now < until { std::thread::sleep((until - now).min(SLICE / 2)); return Ok(Got::Waiting); }
                self.not_before = None;
            }
            match self.phase {
                Phase::Idle => self.ask(at)?,
                Phase::Head { .. } => if !self.answer()? { return Ok(Got::Waiting); },
                Phase::Body { at: here, .. } if here == at => return Ok(Got::Bytes(0)),
                Phase::Body { at: here, end, reusable, .. } => {
                    // A connection that can be kept always is: what is left of a piece takes a few seconds at most, while a new
                    // connection can be refused for twenty (it counts as a second one until the provider sees the first go).
                    let ahead = at > here && at < end;
                    let left = if ahead { at - here } else { end - here };
                    let quick = left as f64 <= self.speed.max(PIECE_MIN as f64);
                    if reusable || (ahead && quick) {
                        let mut waste = [0u8; 64 * 1024];
                        let n = waste.len().min(usize::try_from(left).unwrap_or(usize::MAX));
                        if let Got::Waiting = self.take(&mut waste[..n])? { return Ok(Got::Waiting); }
                    } else {
                        self.note(&format!("dropped to jump from {here} to {at}, {left} bytes left"));
                        self.drop_connection();
                    }
                }
            }
            if Instant::now() > deadline { return Ok(Got::Waiting); }
        }
    }

    fn take(&mut self, buf: &mut [u8]) -> Result<Got, Fail> {
        let (Phase::Body { at, end, reusable, began, from }, Some(conn)) = (&mut self.phase, self.conn.as_mut()) else { return Ok(Got::Waiting) };
        match conn.body(buf) {
            Ok(0) => { self.broke(); self.failed(Fail::Network) }
            Ok(n) => {
                *at += n as u64;
                self.heard = Instant::now();
                self.failures = 0;
                if at == end {
                    let took = began.elapsed().as_secs_f64().max(0.001);
                    let speed = (*end - *from) as f64 / took;
                    // A small piece is mostly its round trip.
                    if *end - *from >= PIECE_MIN * 4 { self.speed = if self.speed > 0.0 { self.speed * 0.6 + speed * 0.4 } else { speed }; }
                    // Growing into it, so a jump soon after the last one stays cheap.
                    let most = if self.speed > 0.0 { (self.speed * PIECE_SECONDS) as u64 } else { PIECE_MAX };
                    self.piece = most.min(self.piece * 2).clamp(PIECE_MIN, PIECE_MAX);
                    if *reusable { self.phase = Phase::Idle; } else { self.drop_connection(); }
                }
                Ok(Got::Bytes(n))
            }
            Err(e) if waiting(&e) => {
                if self.heard.elapsed() > SILENT { self.broke(); return self.failed(Fail::Network); }
                Ok(Got::Waiting)
            }
            Err(_) => { self.broke(); self.failed(Fail::Network) }
        }
    }

    /// Sends the next request, on the connection there is or a new one.
    fn ask(&mut self, at: u64) -> Result<(), Fail> {
        let url = self.found.clone().unwrap_or_else(|| self.url.clone());
        if self.conn.as_ref().is_some_and(|c| c.origin != url.origin()) { self.drop_connection(); }
        if self.conn.is_none() {
            match Conn::open(&url) {
                Ok(conn) => { self.conn = Some(conn); self.connections += 1; }
                Err(_) => return self.failed(Fail::Network).map(|_| ()),
            }
        }
        // A jump: a small piece first, as the next one may come soon (and a file's index is small).
        if at != self.asked_to {
            // One big piece comes far sooner than small ones that grow (3 MB in 0.8 s, not 2.7), but the next jump has to
            // read the rest of it: a smaller one while jumps follow each other, and on a slow line.
            let quick = self.jumped.replace(Instant::now()).is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
            let line = if self.speed > 0.0 { (self.speed * 2.0) as u64 } else { PIECE_JUMP };
            self.piece = line.clamp(PIECE_MIN * 2, if quick { PIECE_JUMP / 4 } else { PIECE_JUMP });
            if self.conn.as_ref().is_some_and(|c| c.used) { self.jumps_kept += 1; }
        }
        let end = if self.closes { self.size.unwrap_or(u64::MAX) } else { at.saturating_add(self.piece).min(self.size.unwrap_or(u64::MAX)) };
        let last = if end == u64::MAX { String::new() } else { (end - 1).to_string() };
        let head = format!("GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nRange: bytes={at}-{last}\r\nConnection: {}\r\n\r\n",
            url.path, url.authority, self.agent, if self.closes { "close" } else { "keep-alive" });
        let conn = self.conn.as_mut().expect("opened above");
        conn.early.clear();
        conn.taken = 0;
        if conn.wire.write_all(head.as_bytes()).and_then(|()| conn.wire.flush()).is_err() {
            let stale = conn.used;
            self.drop_connection();
            // The server let the idle connection go: that is no failure, just a new one.
            return if stale { Ok(()) } else { self.failed(Fail::Network).map(|_| ()) };
        }
        self.heard = Instant::now();
        self.asked_to = end;
        self.phase = Phase::Head { at, end, sent: Instant::now() };
        Ok(())
    }

    /// Reads the answer's headers; false while they haven't all come.
    fn answer(&mut self) -> Result<bool, Fail> {
        let Phase::Head { at, end, sent } = self.phase else { return Ok(true) };
        let Some(conn) = self.conn.as_mut() else { self.phase = Phase::Idle; return Ok(true) };
        let stop = loop {
            if let Some(i) = conn.early.windows(4).position(|w| w == b"\r\n\r\n") { break i + 4; }
            if conn.early.len() > 64 * 1024 { self.drop_connection(); return Err(Fail::Unsupported); }
            let mut buf = [0u8; 4096];
            match conn.wire.read(&mut buf) {
                Ok(n) if n > 0 => conn.early.extend_from_slice(&buf[..n]),
                Err(e) if waiting(&e) => {
                    if sent.elapsed() > SILENT { self.broke(); self.failed(Fail::Network)?; return Ok(true); }
                    return Ok(false);
                }
                _ => {
                    let stale = conn.used && conn.early.is_empty();
                    self.drop_connection();
                    if !stale { self.failed(Fail::Network)?; }
                    return Ok(true);
                }
            }
        };
        let text = String::from_utf8_lossy(&conn.early[..stop]).into_owned();
        conn.taken = stop;
        conn.used = true;
        let mut lines = text.split("\r\n");
        let first = lines.next().unwrap_or("");
        let status: u16 = first.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let headers: Vec<(String, &str)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim())).collect();
        let header = |name: &str| headers.iter().find(|(k, _)| k == name).map(|(_, v)| *v);
        let keeps = !first.starts_with("HTTP/1.0") && !header("connection").is_some_and(|v| v.to_ascii_lowercase().contains("close"));
        let length: Option<u64> = header("content-length").and_then(|v| v.parse().ok());
        // Asked again for the same place, wherever this answer sends us: not a jump.
        if status != 206 { self.asked_to = at; }
        match status {
            206 => {
                // "bytes 0-1048575/8123456789"
                let range = header("content-range").and_then(|v| v.strip_prefix("bytes ")).and_then(|v| v.split_once('/'))
                    .and_then(|(r, size)| Some((r.split_once('-')?.0.parse::<u64>().ok()?, r.split_once('-')?.1.parse::<u64>().ok()?, size.parse::<u64>().ok()?)));
                let Some((from, last, size)) = range else { self.drop_connection(); return Err(Fail::Unsupported) };
                if from != at || last < from || header("transfer-encoding").is_some() || length.is_some_and(|l| l != last - from + 1) || self.size.is_some_and(|s| s != size) {
                    self.drop_connection();
                    return Err(Fail::Unsupported);
                }
                self.size = Some(size);
                if !keeps && !self.closes { self.note("the server closes after each answer"); self.closes = true; }
                (self.busy_since, self.waited) = (None, false);
                self.hops = 0;
                self.heard = Instant::now();
                self.phase = Phase::Body { at, end: last + 1, reusable: keeps && end != u64::MAX, began: sent, from };
            }
            301 | 302 | 303 | 307 | 308 => {
                let from = self.found.clone().unwrap_or_else(|| self.url.clone());
                let to = header("location").and_then(|l| from.join(l));
                self.hops += 1;
                let Some(to) = to.filter(|_| self.hops <= 8) else { self.drop_connection(); return Err(Fail::Unsupported) };
                // An empty answer leaves the connection ready for the next hop, should it be the same server.
                if keeps && length == Some(0) && conn.taken == conn.early.len() { self.phase = Phase::Idle; } else { self.drop_connection(); }
                self.found = Some(to);
            }
            429 | 503 | 509 => {
                self.note(&format!("busy, {status}"));
                self.drop_connection();
                self.waited = true;
                let since = *self.busy_since.get_or_insert_with(Instant::now);
                if since.elapsed() > self.patience { self.busy_since = None; return Err(Fail::Status(status)); }
                // It lets go within seconds or, of a film, after minutes: no need to ask as often then.
                let wait = (300 + since.elapsed().as_millis() as u64 / 4).min(if since.elapsed() > BUSY_FOR { 2000 } else { 1500 });
                self.not_before = Some(Instant::now() + Duration::from_millis(wait));
            }
            200 | 416 => { self.drop_connection(); return Err(Fail::Unsupported); }
            // Where the film's address led has expired: ask the address itself again.
            401 | 403 | 404 | 410 if self.found.is_some() && (self.size.is_some() || self.waited || status == 410) && self.failures == 0 => {
                self.drop_connection();
                self.found = None;
                self.hops = 0;
                self.failures = 1;
            }
            // 409 is core's: another device has the stream, which asking again doesn't change.
            401 | 404 | 409 | 410 => { self.drop_connection(); return Err(Fail::Status(status)); }
            _ => { self.note(&format!("answered {status}")); self.drop_connection(); self.failed(Fail::Status(status))?; }
        }
        Ok(true)
    }

    fn failed(&mut self, why: Fail) -> Result<Got, Fail> {
        self.failures += 1;
        if self.failures >= TRIES { self.failures = 0; return Err(why); }
        // At once the first time: usually a connection that simply ended.
        self.not_before = Some(Instant::now() + Duration::from_millis([0, 500, 1000, 2000, 4000][(self.failures as usize - 1).min(4)]));
        Ok(Got::Waiting)
    }

    fn broke(&mut self) { self.note("the connection was lost"); self.drop_connection(); }

    /// Why the connection was given up, for the log; never the address.
    fn note(&self, why: &str) {
        if cfg!(target_os = "android") || std::env::var_os("JASKTV_PLAYLOG").is_some() {
            eprintln!("jasktv: provider: {why} (connection {}, asked to {}, speed {:.1} MB/s)", self.connections, self.asked_to, self.speed / 1e6);
        }
    }

    fn drop_connection(&mut self) { self.conn = None; self.phase = Phase::Idle; }
}

fn waiting(e: &std::io::Error) -> bool { matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) }

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    const SIZE: u64 = 40 << 20;
    fn byte(at: u64) -> u8 { (at.wrapping_mul(31) ^ (at >> 11)) as u8 }

    /// A provider that allows one connection, and counts it as open for `lag` after it closes.
    pub(crate) struct Provider { pub port: u16, pub refused: Arc<AtomicU32>, pub asked: Arc<AtomicU32> }
    fn provider(keep: bool, lag: Duration, rate: usize) -> Provider {
        serve(SIZE, Arc::new(|at, n| (at..at + n as u64).map(byte).collect()), keep, lag, rate)
    }
    /// The same for a file of `size` bytes, `part` giving the ones it is asked for.
    pub(crate) fn serve(size: u64, part: Arc<dyn Fn(u64, usize) -> Vec<u8> + Send + Sync>, keep: bool, lag: Duration, rate: usize) -> Provider {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (refused, asked) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        // When the one connection was let go; None while it is held.
        let slot: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(Some(Instant::now() - lag)));
        let (r, a) = (refused.clone(), asked.clone());
        std::thread::spawn(move || for tcp in listener.incoming() {
            let (mut tcp, slot, refused, asked, part) = (tcp.unwrap(), slot.clone(), r.clone(), a.clone(), part.clone());
            std::thread::spawn(move || {
                let mut lines = BufReader::new(tcp.try_clone().unwrap());
                let mut mine = false;
                loop {
                    let (mut range, mut path, mut line) = ((0, None), String::new(), String::new());
                    loop {
                        line.clear();
                        if lines.read_line(&mut line).unwrap_or(0) == 0 { if mine { *slot.lock().unwrap() = Some(Instant::now()); } return; }
                        if let Some(p) = line.strip_prefix("GET ") { path = p.split(' ').next().unwrap().into(); }
                        if let Some(v) = line.strip_prefix("Range: bytes=") {
                            let (from, to) = v.trim().split_once('-').unwrap();
                            range = (from.parse::<u64>().unwrap(), to.parse::<u64>().ok());
                        }
                        if line == "\r\n" { break; }
                    }
                    if path.starts_with("/film") || path.starts_with("/api/direct") { let _ = tcp.write_all(format!("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/real?t=1\r\nContent-Length: 0\r\n\r\n").as_bytes()); continue; }
                    if !mine {
                        let mut s = slot.lock().unwrap();
                        if s.is_some_and(|t| t.elapsed() >= lag) { *s = None; mine = true; }
                        else { refused.fetch_add(1, SeqCst); let _ = tcp.write_all(b"HTTP/1.1 509 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"); return; }
                    }
                    asked.fetch_add(1, SeqCst);
                    let end = range.1.map_or(size, |e| (e + 1).min(size));
                    let _ = tcp.write_all(format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{size}\r\nContent-Length: {}\r\n{}\r\n",
                        range.0, end - 1, end - range.0, if keep { "" } else { "Connection: close\r\n" }).as_bytes());
                    let mut at = range.0;
                    while at < end {
                        let n = (end - at).min(rate as u64 / 50);
                        if tcp.write_all(&part(at, n as usize)).is_err() { *slot.lock().unwrap() = Some(Instant::now()); return; }
                        at += n;
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    if !keep { *slot.lock().unwrap() = Some(Instant::now()); return; }
                }
            });
        });
        Provider { port, refused, asked }
    }

    /// Reads `n` bytes from `at`, checking every one; how long the first took.
    fn pull(r: &mut Remote, at: u64, n: u64) -> Duration {
        let (t, mut first, mut buf, mut got) = (Instant::now(), None, vec![0u8; 64 * 1024], 0);
        while got < n {
            assert!(t.elapsed() < Duration::from_secs(20), "stuck at {at}+{got}");
            match r.read(at + got, &mut buf).unwrap() {
                Got::Bytes(k) => {
                    first.get_or_insert(t.elapsed());
                    assert!(buf[..k].iter().enumerate().all(|(i, b)| *b == byte(at + got + i as u64)), "wrong bytes at {}", at + got);
                    got += k as u64;
                }
                Got::Waiting => {}
                Got::End => panic!("ended at {}", at + got),
            }
        }
        first.unwrap()
    }

    #[test]
    fn jumps_stay_on_the_one_connection() {
        let p = provider(true, Duration::from_secs(60), 40 << 20);
        let mut r = Remote::new(&format!("http://127.0.0.1:{}/film", p.port), "t").unwrap();
        pull(&mut r, 0, 3 << 20);
        for at in [30u64 << 20, 5 << 20, 39 << 20, 1 << 20] {
            let first = pull(&mut r, at, 300_000);
            assert!(first < Duration::from_millis(1500), "{first:?}");
        }
        assert_eq!((p.refused.load(SeqCst), r.connections), (0, 1));
        assert_eq!(r.jumps_kept, 4);
        // The end of the file, and past it.
        pull(&mut r, SIZE - 1000, 1000);
        assert_eq!(r.read(SIZE, &mut [0; 8]), Ok(Got::End));
    }

    #[test]
    fn a_connection_carries_the_next_film() {
        let p = provider(true, Duration::from_secs(60), 40 << 20);
        let url = format!("http://127.0.0.1:{}/real", p.port);
        let mut first = Remote::new(&url, "t").unwrap();
        // In the middle of a piece.
        pull(&mut first, 0, 300_000);
        let conn = first.finish(Duration::from_secs(5), || true).expect("the piece ends and the connection stays");
        let mut next = Remote::new(&url, "t").unwrap();
        next.carry_on(conn);
        pull(&mut next, 7 << 20, 300_000);
        assert_eq!((p.refused.load(SeqCst), next.connections), (0, 1));
        assert!(next.finish(Duration::from_secs(5), || false).is_none(), "not wanted any more");
    }

    /// A provider's address that ran out while it was busy: core's own is asked for another. And core's "in use" is an answer.
    #[test]
    fn an_address_that_ran_out_while_waiting_is_asked_for_again() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut old = 0;
            for tcp in listener.incoming() {
                let mut tcp = tcp.unwrap();
                let mut buf = [0u8; 4096];
                let n = tcp.read(&mut buf).unwrap();
                let ask = String::from_utf8_lossy(&buf[..n]).into_owned();
                let reply = if ask.starts_with("GET /core") { format!("HTTP/1.1 302 F\r\nLocation: http://127.0.0.1:{port}/new\r\nContent-Length: 0\r\nConnection: close\r\n\r\n") }
                    else if ask.starts_with("GET /taken") { "HTTP/1.1 409 C\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into() }
                    else if ask.starts_with("GET /new") { "HTTP/1.1 206 P\r\nContent-Range: bytes 0-9/10\r\nContent-Length: 10\r\n\r\n0123456789".into() }
                    else { old += 1; format!("HTTP/1.1 {} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", if old == 1 { 509 } else { 403 }) };
                tcp.write_all(reply.as_bytes()).unwrap();
            }
        });
        let until = |r: &mut Remote| { let t = Instant::now(); loop { match r.head(0) { Ok(Got::Waiting) => assert!(t.elapsed() < Duration::from_secs(10)), other => return other } } };
        let mut r = Remote::new(&format!("http://127.0.0.1:{port}/core"), "t").unwrap();
        r.leads_to(&format!("http://127.0.0.1:{port}/old"));
        assert_eq!((until(&mut r), r.size()), (Ok(Got::Bytes(0)), Some(10)));
        let t = Instant::now();
        let mut r = Remote::new(&format!("http://127.0.0.1:{port}/taken"), "t").unwrap();
        assert_eq!(until(&mut r), Err(Fail::Status(409)));
        assert!(t.elapsed() < Duration::from_secs(2), "said at once");
    }

    #[test]
    fn a_server_that_closes_gets_one_long_request_and_patience() {
        let p = provider(false, Duration::from_millis(1500), 40 << 20);
        let mut r = Remote::new(&format!("http://127.0.0.1:{}/real", p.port), "t").unwrap();
        pull(&mut r, 0, 12 << 20);
        // The first piece, which showed that it closes, then the rest in one.
        assert_eq!(p.asked.load(SeqCst), 2);
        let first = pull(&mut r, 30 << 20, 300_000);
        assert!(p.refused.load(SeqCst) > 0);
        assert!(first < Duration::from_millis(4500), "{first:?}");
    }

    #[test]
    fn an_idle_connection_the_server_dropped_is_simply_made_again() {
        // Answers one request for each connection, promising to keep it.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || for tcp in listener.incoming() {
            let mut tcp = tcp.unwrap();
            let mut buf = [0u8; 4096];
            let n = tcp.read(&mut buf).unwrap();
            let ask = String::from_utf8_lossy(&buf[..n]).into_owned();
            let (from, to) = ask.split_once("bytes=").unwrap().1.split_once("\r\n").unwrap().0.split_once('-').unwrap();
            let (from, to): (u64, u64) = (from.parse().unwrap(), to.parse().unwrap());
            tcp.write_all(format!("HTTP/1.1 206 P\r\nContent-Range: bytes {from}-{to}/{SIZE}\r\n\r\n").as_bytes()).unwrap();
            tcp.write_all(&(from..=to).map(byte).collect::<Vec<_>>()).unwrap();
        });
        let mut r = Remote::new(&format!("http://127.0.0.1:{port}/x"), "t").unwrap();
        pull(&mut r, 0, 4 << 20);
        assert_eq!(r.failures, 0);
    }

    #[test]
    fn addresses() {
        let u = Url::parse("http://a.b:8080/movie/x.mkv?t=1#z").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.path.as_str(), u.authority.as_str()), ("a.b", 8080, "/movie/x.mkv?t=1", "a.b:8080"));
        assert_eq!(u.join("https://c/d").unwrap().port, 443);
        assert_eq!(u.join("/q").unwrap().path, "/q");
        assert_eq!(u.join("y.mkv").unwrap().path, "/movie/y.mkv");
        assert_eq!(Url::parse("http://[::1]:81/a").unwrap().host, "::1");
        assert!(Url::parse("rtsp://a/b").is_none() && Url::parse("http://u:p@a/b").is_none() && Url::parse("http://a/b\r\nX: y").is_none());
    }

    /// Reads JASKTV_REMOTE (an address, never printed) as a player does: the index at the end, then a run from the middle.
    #[test]
    #[ignore = "needs a provider's address"]
    fn a_real_provider() {
        let Ok(url) = std::env::var("JASKTV_REMOTE") else { return };
        let mut r = Remote::new(&url, USER_AGENT).unwrap();
        let (t, mut buf) = (Instant::now(), vec![0u8; 64 * 1024]);
        while r.size().is_none() { r.head(0).unwrap(); assert!(t.elapsed() < Duration::from_secs(60)); }
        let size = r.size().unwrap();
        for (from, want) in [(0, 200 << 10), (size - 300_000, 300_000), (size / 6, 60 << 20), (size / 6 - (5 << 20), 20 << 20), (size / 2, 20 << 20)] {
            let (began, mut first, mut got) = (Instant::now(), None, 0u64);
            while got < want && t.elapsed() < Duration::from_secs(75) {
                match r.read(from + got, &mut buf).unwrap() { Got::Bytes(n) => { first.get_or_insert(began.elapsed()); got += n as u64; } Got::Waiting => {} Got::End => break }
            }
            println!("REAL from {from}: first byte {:?}, {} KiB in {:.1} s, connections {}, jumps kept {}", first, got >> 10, began.elapsed().as_secs_f64(), r.connections, r.jumps_kept);
        }
    }
}
