//! One connection to a playlist's provider for every device at home. A provider that allows one stream goes on counting a
//! closed one for minutes, so a film or channel moved from the PC to the TV waits for the PC's to be forgotten. Here the
//! home server has the connection and hands what comes to whichever device plays: moving it is no news to the provider.
//!
//! A device's core asks the server for the way (`way`), and its player is sent to `/pass/<id>/…` there. A film is asked for
//! in parts, over a connection that is kept from one film to the next; of a channel, the list and its pieces are passed on
//! under names of their own. The id is new each time: whoever played before is told that it is in use (409).
//!
//! Whatever can't be passed on so (an encrypted channel, a list of lists, MPEG-TS, a server that is off or older, a device
//! away from home) is opened from the provider directly, as it was before.
//!
//! Off, unless the server has `JASKTV_PASS=1`: it hasn't been tried on a real provider or a real device.

use crate::Core;
use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tiny_http::{Header, Request, Response};

static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("JASKTV_PASS").is_ok_and(|v| v.trim() == "1"));

/// What a film is asked for in: a small part first, so it begins soon, then ones worth their round trip. Each is had whole
/// before it is passed on, which leaves the connection free however slowly a device reads.
const PART: (u64, u64) = (512 << 10, 4 << 20);
/// A line nobody reads or watches is closed after this long; one whose player only stands still, after `PAUSED`.
const KEEP: Duration = Duration::from_secs(30);
const PAUSED: Duration = Duration::from_secs(20 * 60);
/// How many of a channel's pieces can still be asked for.
const PIECES: usize = 64;
const AGENT: &str = "jaskTV/0.1 (Android)";

/// Whether the home server said that it passes streams on.
pub(crate) static PASSES: AtomicBool = AtomicBool::new(false);

/// The connection, and whose turn it is on it.
struct Upstream { http: ureq::Agent, turn: Mutex<()> }

struct Line {
    login: String,
    key: String,
    /// Where the provider's redirect led.
    to: String,
    agent: String,
    up: Arc<Upstream>,
    began: Instant,
    state: Mutex<State>,
}

struct State {
    /// Who plays it now, and all who did on this login before.
    id: String,
    was: Vec<String>,
    used: Instant,
    /// The provider refused its address: the next to open it gets a new one.
    stale: bool,
    pieces: VecDeque<(u64, String)>,
}

static LINES: Mutex<Vec<Arc<Line>>> = Mutex::new(Vec::new());
/// Logins whose provider won't give a part of a film.
static WHOLE_ONLY: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether this core passes streams on.
pub(crate) fn on(core: &Core) -> bool {
    *ON && core.link.serves()
}

/// Where a player on this device finds `key` at home: a path of this core's own, or an address at the home server. None:
/// at the provider.
pub(crate) fn way(core: &Core, key: &str) -> Option<String> {
    if on(core) {
        return open(core, key);
    }
    (core.link.in_app() && PASSES.load(Ordering::Relaxed) && passable(key)).then(|| crate::logins::passed(core, key)).flatten()
}

fn passable(key: &str) -> bool {
    ["movie|", "ep|", "live|"].iter().any(|k| key.starts_with(k))
}

fn is_list(address: &str) -> bool {
    let path = address.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    path.ends_with(".m3u8") || path.ends_with(".mpd")
}

/// Has `key` passed on by this core from now on, to whoever asked. The path to play.
pub(crate) fn open(core: &Core, key: &str) -> Option<String> {
    static OPENING: Mutex<()> = Mutex::new(());
    if !on(core) || !passable(key) {
        return None;
    }
    let login = core.api.login_of_key(core, key)?;
    let live = key.starts_with("live|");
    // With streams to spare each device has its own.
    if core.provider.streams_allowed(&login) != 1 || (!live && lock(&WHOLE_ONLY).contains(&login)) {
        return None;
    }
    let _one = lock(&OPENING);
    let held = lock(&LINES).iter().find(|l| l.login == login).cloned();
    let id = jasktv_engine::random_hex(16);
    if let Some(line) = held.as_ref().filter(|l| l.key == key && !lock(&l.state).stale) {
        let mut s = lock(&line.state);
        let before = std::mem::replace(&mut s.id, id);
        s.was.push(before);
        s.used = Instant::now();
        return Some(line.path(&s.id));
    }
    let again = held.as_ref().is_some_and(|l| l.key == key);
    let (mut to, agent) = core.api.upstream(core, key, again)?;
    // Another film goes over the connection there is. A channel has none that lasts.
    let up = held.as_ref().filter(|l| !live && !l.live()).map_or_else(|| Arc::new(Upstream {
        http: ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout_read(Duration::from_secs(15)).build(),
        turn: Mutex::new(()),
    }), |l| l.up.clone());
    let agent = if agent.is_empty() { AGENT.to_string() } else { agent };
    let mut pieces = VecDeque::new();
    if live {
        if !is_list(&to) {
            return None;
        }
        let reply = up.http.get(&to).set("User-Agent", &agent).call().ok()?;
        to = reply.get_url().to_string();
        pieces = own_list(&reply.into_string().ok()?, &to)?.1.into();
    } else if is_list(&to) {
        return None;
    }
    let was = held.as_ref().map(|l| { let s = lock(&l.state); s.was.iter().cloned().chain([s.id.clone()]).collect() }).unwrap_or_default();
    let line = Arc::new(Line { login: login.clone(), key: key.to_string(), to, agent, up, began: Instant::now(),
        state: Mutex::new(State { id: id.clone(), was, used: Instant::now(), stale: false, pieces }) });
    {
        let mut lines = lock(&LINES);
        lines.retain(|l| l.login != login);
        lines.push(line.clone());
    }
    let (core, kept) = (core.api.core(), line.clone());
    let _ = std::thread::Builder::new().name("pass".into()).spawn(move || if let Some(core) = core { mind(&core, &kept) });
    Some(line.path(&id))
}

/// Closes the line when it's over, and keeps this computer awake while it's used.
fn mind(core: &Core, line: &Arc<Line>) {
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let idle = lock(&line.state).used.elapsed();
        crate::tv::stay_awake(idle < 2 * KEEP);
        let mut lines = lock(&LINES);
        if !lines.iter().any(|l| Arc::ptr_eq(l, line)) {
            break;
        }
        if idle > KEEP {
            // Asked without the lock: it takes others.
            drop(lines);
            let watched = crate::logins::plays_on(core, &line.login);
            lines = lock(&LINES);
            if (!watched || idle > PAUSED) && lock(&line.state).used.elapsed() > KEEP {
                lines.retain(|l| !Arc::ptr_eq(l, line));
                break;
            }
        }
    }
    crate::tv::stay_awake(false);
    // The provider counts it from now, unless another film has its connection.
    if !lock(&LINES).iter().any(|l| Arc::ptr_eq(&l.up, &line.up)) {
        crate::logins::line_ended(core, &line.login, line.live(), line.began.elapsed());
    }
}

impl Line {
    fn live(&self) -> bool {
        self.key.starts_with("live|")
    }

    fn path(&self, id: &str) -> String {
        format!("/pass/{id}/{}", if self.live() { "live.m3u8" } else { "film" })
    }

    /// Marks it as used, if it is still `id`'s.
    fn is_for(&self, id: &str) -> bool {
        let mut s = lock(&self.state);
        let yes = s.id == id;
        if yes {
            s.used = Instant::now();
        }
        yes
    }

    /// The status to pass on for a failed request.
    fn failed(&self, e: &ureq::Error) -> u16 {
        match e {
            ureq::Error::Status(code, _) => {
                if matches!(code, 401 | 403 | 404 | 410) {
                    lock(&self.state).stale = true;
                    // The player asks its core for the way again.
                    return 410;
                }
                *code
            }
            ureq::Error::Transport(_) => 502,
        }
    }

    /// The bytes `from..to` of the film, or as many as there are, and the film's size.
    fn part(&self, from: u64, to: u64) -> Result<(Vec<u8>, u64), u16> {
        let _turn = lock(&self.up.turn);
        let reply = self.up.http.get(&self.to).set("User-Agent", &self.agent).set("Range", &format!("bytes={from}-{}", to - 1)).call().map_err(|e| self.failed(&e))?;
        let size = reply.header("Content-Range").and_then(|v| v.strip_prefix(&format!("bytes {from}-"))).and_then(|v| v.split_once('/')).and_then(|(_, size)| size.parse::<u64>().ok());
        let Some(size) = size.filter(|_| reply.status() == 206) else {
            // Another way of playing it is found when the player asks again.
            lock(&WHOLE_ONLY).insert(self.login.clone());
            lock(&self.state).stale = true;
            return Err(410);
        };
        let want = to.min(size).saturating_sub(from);
        let mut bytes = Vec::with_capacity(want as usize);
        // To the very end, which gives the connection back.
        reply.into_reader().take(to - from + 1).read_to_end(&mut bytes).map_err(|_| 502u16)?;
        if bytes.len() as u64 == want { Ok((bytes, size)) } else { Err(502) }
    }
}

/// The provider's list with our names for its pieces, and where those are. None: it needs more than its pieces.
fn own_list(text: &str, at: &str) -> Option<(String, Vec<(u64, String)>)> {
    if !text.trim_start().starts_with("#EXTM3U") {
        return None;
    }
    let (mut n, mut out, mut pieces) = (0u64, String::new(), Vec::new());
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(v) = l.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            n = v.trim().parse().ok()?;
        }
        let key = l.starts_with("#EXT-X-KEY") && !l.contains("METHOD=NONE");
        if key || ["#EXT-X-MAP", "#EXT-X-BYTERANGE", "#EXT-X-STREAM-INF", "#EXT-X-MEDIA:", "#EXT-X-ENDLIST"].iter().any(|t| l.starts_with(t)) {
            return None;
        }
        if l.starts_with('#') {
            out.push_str(l);
        } else {
            out.push_str(&format!("p{n}.ts"));
            pieces.push((n, beside(at, l)));
            n += 1;
        }
        out.push('\n');
    }
    (!pieces.is_empty()).then_some((out, pieces))
}

/// Where `piece` of the list at `list` is.
fn beside(list: &str, piece: &str) -> String {
    if piece.contains("://") {
        return piece.into();
    }
    let host = list.find("://").map_or(0, |i| i + 3);
    if let Some(rest) = piece.strip_prefix("//") {
        return format!("{}{rest}", &list[..host]);
    }
    let root = list[host..].find('/').map_or(list.len(), |i| host + i);
    if piece.starts_with('/') {
        return format!("{}{piece}", &list[..root]);
    }
    let path = list.split(['?', '#']).next().unwrap_or(list);
    format!("{}/{piece}", &path[..path.rfind('/').filter(|i| *i >= root).unwrap_or(path.len())])
}

/// A film from `at` to `end`, a part at a time.
struct Film { line: Arc<Line>, id: String, at: u64, end: u64, have: Vec<u8>, read: usize }

impl Read for Film {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let over = |why: &str| std::io::Error::other(why.to_string());
        if self.read == self.have.len() {
            if self.at >= self.end {
                return Ok(0);
            }
            if !self.line.is_for(&self.id) {
                return Err(over("another device plays it now"));
            }
            let next = self.end.min(self.at + PART.1);
            (self.have, self.read) = (self.line.part(self.at, next).map_err(|code| over(&format!("the provider said {code}")))?.0, 0);
            self.at = next;
        }
        let n = buf.len().min(self.have.len() - self.read);
        buf[..n].copy_from_slice(&self.have[self.read..self.read + n]);
        self.read += n;
        self.line.is_for(&self.id);
        Ok(n)
    }
}

/// GET /pass/<id>/<name>
pub(crate) fn serve(request: Request, id: &str, name: &str) {
    let lines = lock(&LINES).clone();
    let Some(line) = lines.iter().find(|l| l.is_for(id)).cloned() else {
        // Told apart: another device has it, or the line was closed and is to be asked for again.
        let taken = lines.iter().any(|l| lock(&l.state).was.iter().any(|w| w == id));
        let _ = request.respond(Response::empty(if taken { 409 } else { 410 }));
        return;
    };
    let refuse = |request: Request, code: u16| { let _ = request.respond(Response::empty(code)); };
    let header = |name: &str, value: &str| Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("plain text");
    if !line.live() {
        let range = request.headers().iter().find(|h| h.field.equiv("Range")).and_then(|h| range(h.value.as_str()));
        let (from, last) = range.unwrap_or((0, None));
        let wanted = last.map_or(u64::MAX, |l| l.saturating_add(1));
        let first = wanted.min(from.saturating_add(PART.0));
        let (have, size) = match line.part(from, first) {
            Ok(got) => got,
            Err(code) => return refuse(request, code),
        };
        let end = wanted.min(size);
        let film = Film { at: first.min(end), end, have, read: 0, line, id: id.to_string() };
        let mut headers = vec![header("Content-Type", "application/octet-stream"), header("Accept-Ranges", "bytes")];
        if range.is_some() {
            headers.push(header("Content-Range", &format!("bytes {from}-{}/{size}", end - 1)));
        }
        let code = if range.is_some() { 206 } else { 200 };
        let _ = request.respond(Response::new(code.into(), headers, film, Some((end - from) as usize), None).with_chunked_threshold(usize::MAX));
        return;
    }
    let ask = |url: &str| line.up.http.get(url).set("User-Agent", &line.agent).call().map_err(|e| line.failed(&e));
    if name == "live.m3u8" {
        let list = ask(&line.to).and_then(|r| r.into_string().map_err(|_| 502)).and_then(|t| own_list(&t, &line.to).ok_or(410));
        match list {
            Ok((text, pieces)) => {
                let mut s = lock(&line.state);
                for (n, url) in pieces {
                    s.pieces.retain(|p| p.0 != n);
                    s.pieces.push_back((n, url));
                }
                while s.pieces.len() > PIECES {
                    s.pieces.pop_front();
                }
                drop(s);
                let _ = request.respond(Response::from_string(text).with_chunked_threshold(usize::MAX).with_header(header("Content-Type", "application/vnd.apple.mpegurl")).with_header(header("Cache-Control", "no-store")));
            }
            Err(code) => refuse(request, code),
        }
        return;
    }
    let n = name.strip_prefix('p').and_then(|n| n.strip_suffix(".ts")).and_then(|n| n.parse::<u64>().ok());
    let url = n.and_then(|n| lock(&line.state).pieces.iter().find(|p| p.0 == n).map(|p| p.1.clone()));
    let Some(url) = url else { return refuse(request, 404) };
    // A piece that is gone says nothing about the channel.
    match line.up.http.get(&url).set("User-Agent", &line.agent).call() {
        Ok(r) => {
            let length = r.header("Content-Length").and_then(|l| l.parse().ok());
            let _ = request.respond(Response::new(200.into(), vec![header("Content-Type", "video/mp2t")], r.into_reader(), length, None).with_chunked_threshold(usize::MAX));
        }
        Err(ureq::Error::Status(code, _)) => refuse(request, code),
        Err(_) => refuse(request, 502),
    }
}

/// "bytes=5-9" as (5, Some(9)). None: not one that can be given.
fn range(v: &str) -> Option<(u64, Option<u64>)> {
    let (from, last) = v.trim().strip_prefix("bytes=")?.split_once('-')?;
    let (from, last) = (from.parse().ok()?, if last.is_empty() { None } else { Some(last.parse().ok()?) });
    last.is_none_or(|l| l >= from).then_some((from, last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_channel_gets_names_of_our_own() {
        let list = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:7\n#EXTINF:4.0,\n/hls/t/7.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:4.0,\nb.ts?x=1\n";
        let (text, pieces) = own_list(list, "http://a:81/live/c.m3u8?token=2").unwrap();
        assert_eq!(pieces, [(7, "http://a:81/hls/t/7.ts".to_string()), (8, "http://a:81/live/b.ts?x=1".to_string())]);
        assert!(text.contains("#EXTINF:4.0,\np7.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:4.0,\np8.ts\n") && !text.contains("token"));
        for other in ["#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:4,\na.ts\n", "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\na.m3u8\n", "#EXTM3U\n#EXTINF:4,\na.ts\n#EXT-X-ENDLIST\n", "#EXTM3U\n", "<html>"] {
            assert!(own_list(other, "http://a/b").is_none(), "{other}");
        }
    }

    #[test]
    fn ranges() {
        assert_eq!((range("bytes=5-9"), range("bytes=5-"), range("bytes=-5"), range("bytes=9-5"), range("x")), (Some((5, Some(9))), Some((5, None)), None, None, None));
    }

    /// Two devices, one after the other, read a film that is asked for on one connection.
    #[test]
    fn a_film_moves_without_a_new_connection() {
        const SIZE: usize = 3 << 20;
        let byte = |i: usize| (i % 251) as u8;
        let provider = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = provider.local_addr().unwrap();
        let made = Arc::new(AtomicUsize::new(0));
        let count = made.clone();
        std::thread::spawn(move || for tcp in provider.incoming() {
            count.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                use std::io::{BufRead, Write};
                let mut out = tcp.unwrap();
                let mut lines = std::io::BufReader::new(out.try_clone().unwrap()).lines();
                let mut asked = (0, 0);
                while let Some(Ok(l)) = lines.next() {
                    if let Some((from, last)) = l.to_ascii_lowercase().strip_prefix("range: bytes=").and_then(|r| r.split_once('-')) {
                        asked = (from.parse::<usize>().unwrap(), last.trim().parse::<usize>().unwrap().min(SIZE - 1));
                    }
                    if l.is_empty() {
                        let _ = write!(out, "HTTP/1.1 206 P\r\nContent-Range: bytes {}-{}/{SIZE}\r\nContent-Length: {}\r\n\r\n", asked.0, asked.1, asked.1 + 1 - asked.0);
                        let _ = out.write_all(&(asked.0..=asked.1).map(byte).collect::<Vec<u8>>());
                    }
                }
            });
        });
        let up = Arc::new(Upstream { http: ureq::AgentBuilder::new().build(), turn: Mutex::new(()) });
        let line = Arc::new(Line { login: "pass-test".into(), key: "movie|u|1".into(), to: format!("http://{at}/film"), agent: "t".into(), up, began: Instant::now(),
            state: Mutex::new(State { id: "tv".into(), was: vec![], used: Instant::now(), stale: false, pieces: VecDeque::new() }) });
        lock(&LINES).push(line.clone());
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let here = format!("http://{}", server.server_addr().to_ip().unwrap());
        std::thread::spawn(move || for r in server.incoming_requests() {
            let path = r.url().to_string();
            std::thread::spawn(move || { let p: Vec<&str> = path.split('/').collect(); serve(r, p[2], p[3]) });
        });
        let get = |id: &str, range: &str| ureq::get(&format!("{here}/pass/{id}/film")).set("Range", range).call();
        let first = get("tv", "bytes=0-999999").unwrap();
        assert_eq!((first.status(), first.header("Content-Range"), first.header("Transfer-Encoding")), (206, Some("bytes 0-999999/3145728"), None));
        let mut bytes = Vec::new();
        first.into_reader().read_to_end(&mut bytes).unwrap();
        assert!(bytes.len() == 1_000_000 && bytes.iter().enumerate().all(|(i, b)| *b == byte(i)));
        // The phone goes on with it.
        { let mut s = lock(&line.state); s.was.push("tv".into()); s.id = "phone".into(); }
        let mut bytes = Vec::new();
        get("phone", "bytes=1000000-").unwrap().into_reader().read_to_end(&mut bytes).unwrap();
        assert!(bytes.len() == SIZE - 1_000_000 && bytes.iter().enumerate().all(|(i, b)| *b == byte(i + 1_000_000)));
        assert_eq!(made.load(Ordering::SeqCst), 1, "one connection for both");
        let code = |id: &str| match get(id, "bytes=0-9") { Err(ureq::Error::Status(c, _)) => c, _ => 0 };
        assert_eq!((code("tv"), code("nobody")), (409, 410));
        lock(&LINES).retain(|l| l.login != "pass-test");
    }
}
