//! A live stream being played, in memory: the pieces its provider lists, fetched over one connection as they appear and
//! kept for as long as there is room. The provider lists only the last minute or so, so this is what a viewer goes back
//! into. The player reads a list of its own ([`LiveStore::list`]) with every piece there is, and goes about in it as in any
//! stream with a past. How much is kept is the memory films have (Settings, Playback).
//!
//! Only what's plain is kept so: pieces that are encrypted, or need another file to be read, are the player's own to fetch.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use crate::remote::{Fail, Got};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const SLICE: Duration = Duration::from_millis(100);
/// Without an answer for this long, the stream has ended or the connection is lost.
const LOST: Duration = Duration::from_secs(20);
/// Pieces refused for this long from the start: they won't come, though the list does. A busy provider is given LOST.
const REFUSED: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 3000 });
/// The list isn't asked for more often than this (seconds).
const SOONEST: f64 = if cfg!(test) { 0.05 } else { 1.0 };

struct Piece {
    /// Its number in our list, which has no gaps, and in the provider's.
    n: u64,
    theirs: u64,
    seconds: f64,
    url: String,
    /// What comes doesn't follow on from the piece before.
    apart: bool,
    bytes: Vec<u8>,
    size: Option<usize>,
    done: bool,
    /// The provider let go of it before it was fetched: the player goes on to the next.
    gone: bool,
}

#[derive(Default)]
struct State {
    pieces: VecDeque<Piece>,
    next: u64,
    /// The breaks among the pieces let go, which the list has to count.
    breaks: u64,
    longest: f64,
    /// The piece the player reads, or read last.
    want: Option<u64>,
    limit: usize,
    network: u64,
    ready: bool,
    refused: bool,
    failed: Option<Fail>,
    /// What the last piece asked for was refused with; 0 once one comes.
    refused_with: u16,
    quit: bool,
}

struct Shared { url: String, agent: String, state: Mutex<State>, moved: Condvar }

pub struct LiveStore(Arc<Shared>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }

struct Listed { theirs: u64, seconds: f64, url: String, apart: bool }

/// Where `piece` of the list at `list` is.
fn beside(list: &str, piece: &str) -> String {
    if piece.contains("://") { return piece.into(); }
    let host = list.find("://").map_or(0, |i| i + 3);
    let root = list[host..].find('/').map_or(list.len(), |i| host + i);
    if piece.starts_with('/') { return format!("{}{piece}", &list[..root]); }
    let path = list.split(['?', '#']).next().unwrap_or(list);
    format!("{}/{piece}", &path[..path.rfind('/').filter(|i| *i >= root).unwrap_or(path.len())])
}

/// A provider's list of pieces. None: not one that can be kept.
fn read_list(text: &str, at: &str) -> Option<(f64, Vec<Listed>)> {
    if !text.trim_start().starts_with("#EXTM3U") { return None; }
    let (mut theirs, mut seconds, mut longest, mut apart, mut out) = (0, 0.0, 0.0f64, false, Vec::new());
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(v) = l.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") { theirs = v.trim().parse().ok()?; }
        else if let Some(v) = l.strip_prefix("#EXTINF:") { seconds = v.split(',').next()?.trim().parse().ok()?; }
        else if l == "#EXT-X-DISCONTINUITY" { apart = true; }
        else if l.starts_with("#EXT-X-KEY") && !l.contains("METHOD=NONE") { return None; }
        else if ["#EXT-X-MAP", "#EXT-X-BYTERANGE", "#EXT-X-STREAM-INF", "#EXT-X-ENDLIST"].iter().any(|t| l.starts_with(t)) { return None; }
        else if !l.starts_with('#') {
            out.push(Listed { theirs, seconds, url: beside(at, l), apart });
            longest = longest.max(seconds);
            (theirs, apart) = (theirs + 1, false);
        }
    }
    Some((longest, out))
}

/// One of the streams in a piece of MPEG-TS: the kind it says it is (0xE0 and up a picture, 0xC0 and up or 0xBD sound), and
/// when each of its parts is due (90 kHz).
struct Flow { pid: u16, kind: u8, times: Vec<i64> }

fn flows(ts: &[u8]) -> Vec<Flow> {
    let mut out: Vec<Flow> = Vec::new();
    for p in ts.chunks_exact(188) {
        // Only packets a part begins in.
        if p[0] != 0x47 || p[1] & 0x40 == 0 || p[3] & 0x10 == 0 { continue; }
        let from = if p[3] & 0x20 != 0 { 5 + p[4] as usize } else { 4 };
        let Some(h) = p.get(from..from + 14) else { continue };
        if h[..3] != [0, 0, 1] || !matches!(h[3], 0xBD | 0xC0..=0xEF | 0xFD) || h[7] & 0x80 == 0 { continue; }
        let b = |i: usize| i64::from(h[i]);
        let at = (b(9) >> 1 & 7) << 30 | b(10) << 22 | (b(11) >> 1) << 15 | b(12) << 7 | b(13) >> 1;
        let pid = u16::from(p[1] & 0x1F) << 8 | u16::from(p[2]);
        match out.iter_mut().find(|f| f.pid == pid) { Some(f) => f.times.push(at), None => out.push(Flow { pid, kind: h[3], times: vec![at] }) }
    }
    out
}

/// What a piece holds, for the log: sound that is missing, or timed far from the picture, is what a player waits for in vain.
fn told(ts: &[u8]) -> String {
    let all = flows(ts);
    let zero = all.iter().find(|f| f.kind & 0xF0 == 0xE0).or(all.first()).map_or(0, |f| f.times[0]);
    let s = |t: i64| (t - zero) as f64 / 90_000.0;
    let each: Vec<String> = all.iter().map(|f| format!("{:x}: {} from {:.1} to {:.1} s", f.kind, f.times.len(), s(f.times[0]), s(f.times[f.times.len() - 1]))).collect();
    if each.is_empty() { "nothing timed".into() } else { each.join(", ") }
}

/// The picture's frame rate, from when its frames are due; None while two of the usual ones fit, or none does. As
/// `LoadRate.measure` (ExoHost.kt) does it for a file.
fn frame_rate(ts: &[u8]) -> Option<f32> {
    let mut t = flows(ts).into_iter().find(|f| f.kind & 0xF0 == 0xE0)?.times;
    t.sort_unstable();
    // They come in decoding order, so the last few may have some still to come between them.
    t.truncate(t.len().saturating_sub(8));
    if t.len() < 12 { return None; }
    let mut gaps: Vec<i64> = t.windows(2).map(|w| w[1] - w[0]).collect();
    let span = (t[t.len() - 1] - t[0]) as f64;
    let count = gaps.len();
    let step = *gaps.select_nth_unstable(count / 2).1 as f64;
    if step <= 0.0 { return None; }
    let frames: f64 = gaps.iter().map(|g| (*g as f64 / step).round()).sum();
    let (fps, slack) = (frames * 90_000.0 / span, 90.0 / span + 0.0001);
    let mut fit = [23.976, 24.0, 25.0, 29.97, 30.0, 47.952, 48.0, 50.0, 59.94, 60.0].into_iter().filter(|r| (fps - r).abs() / r <= slack);
    match (fit.next(), fit.next()) { (Some(r), None) => Some(r as f32), _ => None }
}

impl State {
    fn held(&self) -> usize { self.pieces.iter().map(|p| p.bytes.len()).sum() }

    /// Takes in what the provider lists now.
    fn merge(&mut self, longest: f64, listed: Vec<Listed>) {
        self.longest = self.longest.max(longest);
        let last = self.pieces.back().map(|p| p.theirs);
        // It started counting anew: everything listed is new.
        let anew = last.is_some_and(|last| listed.last().is_some_and(|l| l.theirs + 50 < last));
        for l in listed {
            let before = self.pieces.back().map(|p| p.theirs);
            if !anew && before.is_some_and(|b| l.theirs <= b) || anew && before.is_some_and(|b| b != last.unwrap() && l.theirs <= b) { continue; }
            let apart = l.apart || before.is_some_and(|b| l.theirs != b + 1);
            self.pieces.push_back(Piece { n: self.next, theirs: l.theirs, seconds: l.seconds, url: l.url, apart, bytes: Vec::new(), size: None, done: false, gone: false });
            self.next += 1;
        }
    }

    fn let_go(&mut self) {
        if let Some(p) = self.pieces.pop_front() { self.breaks += u64::from(p.apart); }
    }

    /// The piece to fetch: the one the player waits for, then those after it as they come, then the ones before it that
    /// the provider still has. None while there's no room for more than what the player hasn't read.
    fn due(&mut self) -> Option<u64> {
        let from = self.want.unwrap_or(0);
        while self.held() > self.limit {
            if self.pieces.front().is_none_or(|p| p.n >= from) { return self.pieces.iter().find(|p| p.n == from && !p.done).map(|p| p.n); }
            self.let_go();
        }
        let after = self.pieces.iter().find(|p| p.n >= from && !p.done).map(|p| p.n);
        // Not at the cost of what's held.
        let room = self.held() < self.limit / 4 * 3;
        after.or_else(|| self.pieces.iter().rev().find(|p| p.n < from && !p.done).filter(|_| room).map(|p| p.n))
    }

    fn piece(&mut self, n: u64) -> Option<&mut Piece> {
        let first = self.pieces.front()?.n;
        self.pieces.get_mut(n.checked_sub(first)? as usize)
    }
}

impl Shared {
    fn wait<'a>(&self, st: MutexGuard<'a, State>, time: Duration) -> MutexGuard<'a, State> {
        self.moved.wait_timeout(st, time).unwrap_or_else(|e| e.into_inner()).0
    }

    fn run(&self) {
        let http: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(5)
            .timeout_connect(Some(Duration::from_secs(8))).timeout_recv_response(Some(Duration::from_secs(10))).timeout_recv_body(Some(Duration::from_secs(30)))
            .build().into();
        let get = |url: &str| http.get(url).header("User-Agent", &self.agent).call();
        let (mut look_at, mut heard) = (Instant::now(), Instant::now());
        // Whether a piece ever came, and since when none does.
        let (mut any, mut failing) = (false, None::<Instant>);
        loop {
            if lock(&self.state).quit { return; }
            if Instant::now() >= look_at {
                let mut why = Fail::Network;
                let mut list = None;
                if let Ok(mut r) = get(&self.url) {
                    let at = { use ureq::ResponseExt; r.get_uri().to_string() };
                    if r.status().as_u16() >= 400 { why = Fail::Status(r.status().as_u16()); }
                    else if let Ok(text) = r.body_mut().read_to_string() {
                        list = read_list(&text, &at);
                        if list.is_none() { why = Fail::Unsupported; }
                    }
                }
                let mut st = lock(&self.state);
                match list {
                    Some((longest, listed)) => {
                        heard = Instant::now();
                        let before = st.next;
                        st.merge(longest, listed);
                        st.ready |= !st.pieces.is_empty();
                        // As a player would: after a piece's length, sooner when nothing had been added.
                        let wait = if st.next > before { st.pieces.back().map_or(2.0, |p| p.seconds) } else { st.longest / 2.0 };
                        look_at = Instant::now() + Duration::from_secs_f64(wait.clamp(SOONEST, 10.0));
                    }
                    None if !st.ready => {
                        if matches!(why, Fail::Unsupported) { st.refused = true; } else { st.failed = Some(why); }
                        self.moved.notify_all();
                        return;
                    }
                    None => {
                        if heard.elapsed() > LOST { st.failed = Some(why); }
                        look_at = Instant::now() + Duration::from_secs(1);
                    }
                }
                self.moved.notify_all();
            }
            let mut st = lock(&self.state);
            // The player says where it begins: that one first, not the oldest.
            if st.want.is_none() { drop(self.wait(st, Duration::from_millis(50))); continue; }
            let Some(n) = st.due() else { drop(self.wait(st, Duration::from_millis(200))); continue; };
            let Some(url) = st.piece(n).map(|p| { p.bytes.clear(); p.size = None; p.url.clone() }) else { continue };
            drop(st);
            match self.fetch(&get, n, &url) {
                Ok(()) => {
                    (heard, failing) = (Instant::now(), None);
                    lock(&self.state).refused_with = 0;
                    if !std::mem::replace(&mut any, true) {
                        if let Some(p) = lock(&self.state).piece(n) { eprintln!("jasktv: live stream's first piece, {:.1} s: {}", p.seconds, told(&p.bytes)); }
                    }
                }
                // The provider has let go of it. With nothing held before it, neither is it in the list any more.
                Err(Fail::Status(404 | 410)) => {
                    let mut st = lock(&self.state);
                    if let Some(p) = st.piece(n) { (p.done, p.gone) = (true, true); }
                    while st.pieces.front().is_some_and(|p| p.n <= n && (p.gone || !p.done)) { st.let_go(); }
                    self.moved.notify_all();
                }
                Err(why) => {
                    let mut st = lock(&self.state);
                    // The list may go on coming all the while.
                    let since = failing.get_or_insert_with(Instant::now).elapsed();
                    let refused = matches!(why, Fail::Status(code) if !matches!(code, 429 | 503 | 509));
                    if let Fail::Status(code) = why { st.refused_with = code; }
                    if since > LOST || !any && refused && since > REFUSED { st.failed = Some(why); }
                    drop(self.wait(st, Duration::from_millis(if cfg!(test) { 70 } else { 700 })));
                }
            }
        }
    }

    fn fetch(&self, get: &dyn Fn(&str) -> Result<ureq::http::Response<ureq::Body>, ureq::Error>, n: u64, url: &str) -> Result<(), Fail> {
        let mut r = get(url).map_err(|_| Fail::Network)?;
        if r.status().as_u16() >= 400 { return Err(Fail::Status(r.status().as_u16())); }
        let size = r.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse::<usize>().ok()).filter(|n| *n > 0);
        let mut body = r.body_mut().as_reader();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let got = body.read(&mut buf);
            let mut st = lock(&self.state);
            if st.quit { return Ok(()); }
            let Some(p) = st.piece(n) else { return Ok(()) };
            p.size = size;
            match got {
                Ok(0) => {
                    if size.is_some_and(|s| p.bytes.len() < s) { return Err(Fail::Network); }
                    (p.size, p.done) = (Some(p.bytes.len()), true);
                    self.moved.notify_all();
                    return Ok(());
                }
                Ok(k) => { p.bytes.extend_from_slice(&buf[..k]); st.network += k as u64; }
                Err(_) => return Err(Fail::Network),
            }
            self.moved.notify_all();
        }
    }
}

impl LiveStore {
    /// Keeps the stream listed at `url`, up to `limit` bytes of it.
    pub fn open(url: &str, agent: &str, limit: u64) -> LiveStore {
        let shared = Arc::new(Shared { url: url.into(), agent: agent.into(), state: Mutex::new(State { limit: limit.max(16 << 20) as usize, ..Default::default() }), moved: Condvar::new() });
        let s = shared.clone();
        std::thread::Builder::new().name("live".into()).spawn(move || s.run()).ok();
        LiveStore(shared)
    }

    /// Waits for the provider's first list. False: the player has to play it by itself.
    pub fn ready(&self, most: Duration) -> bool {
        let until = Instant::now() + most;
        let mut st = lock(&self.0.state);
        while !st.ready && !st.refused && st.failed.is_none() && Instant::now() < until { st = self.0.wait(st, SLICE); }
        st.ready
    }

    /// Not a word from the provider yet: it isn't to be asked over a second connection meanwhile.
    pub fn unanswered(&self) -> bool { let st = lock(&self.0.state); !st.ready && !st.refused && st.failed.is_none() }

    /// The status the provider refuses its pieces with, while they are asked for again; 0 when it doesn't.
    pub fn refused_with(&self) -> u16 { lock(&self.0.state).refused_with }

    /// The picture's frame rate, as soon as enough of the first piece is here.
    pub fn frame_rate(&self) -> Option<f32> {
        let st = lock(&self.0.state);
        let bytes = &st.pieces.iter().find(|p| !p.bytes.is_empty())?.bytes;
        frame_rate(&bytes[..bytes.len().min(8 << 20)])
    }

    pub fn set_limit(&self, bytes: u64) { lock(&self.0.state).limit = bytes.max(16 << 20) as usize; }

    /// Android is short of memory: no more than there is.
    pub fn stop_growing(&self) { let mut st = lock(&self.0.state); st.limit = st.limit.min(st.held().max(32 << 20)); }

    /// (bytes held, the most there may be, bytes read from the network)
    pub fn stats(&self) -> (u64, u64, u64) { let st = lock(&self.0.state); (st.held() as u64, st.limit as u64, st.network) }

    /// The list the player reads: every piece there is, by our numbers ("12.ts").
    pub fn list(&self) -> String {
        use std::fmt::Write;
        let st = lock(&self.0.state);
        let mut out = format!("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n#EXT-X-DISCONTINUITY-SEQUENCE:{}\n",
            st.longest.ceil().max(1.0) as u64, st.pieces.front().map_or(st.next, |p| p.n), st.breaks);
        for p in &st.pieces {
            if p.apart { out.push_str("#EXT-X-DISCONTINUITY\n"); }
            if p.gone { out.push_str("#EXT-X-GAP\n"); }
            let _ = write!(out, "#EXTINF:{:.3},\n{}.ts\n", p.seconds, p.n);
        }
        out
    }

    /// Waits a moment for a piece's size.
    pub fn size(&self, n: u64) -> Result<Option<usize>, Fail> {
        let mut st = lock(&self.0.state);
        if st.want != Some(n) { st.want = Some(n); self.0.moved.notify_all(); }
        for turn in 0..2 {
            match st.piece(n) {
                None => return Err(Fail::Status(404)),
                Some(p) if p.gone => return Err(Fail::Status(404)),
                Some(p) if p.size.is_some_and(|s| s > 0) => return Ok(p.size),
                _ => {}
            }
            if let Some(why) = st.failed.take() { return Err(why); }
            if turn == 0 { st = self.0.wait(st, SLICE); }
        }
        Ok(None)
    }

    /// Reads a piece from `at`, waiting a moment when that isn't there yet.
    pub fn read(&self, n: u64, at: usize, buf: &mut [u8]) -> Result<Got, Fail> {
        let mut st = lock(&self.0.state);
        for turn in 0..2 {
            let Some(p) = st.piece(n) else { return Err(Fail::Status(404)) };
            let k = p.bytes.len().saturating_sub(at).min(buf.len());
            if k > 0 { buf[..k].copy_from_slice(&p.bytes[at..at + k]); return Ok(Got::Bytes(k)); }
            if p.done { return Ok(Got::End); }
            if let Some(why) = st.failed.take() { return Err(why); }
            if turn == 0 { st = self.0.wait(st, SLICE); }
        }
        Ok(Got::Waiting)
    }
}

impl Drop for LiveStore {
    fn drop(&mut self) { lock(&self.0.state).quit = true; self.0.moved.notify_all(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// A provider whose list holds the last six pieces of 100 KB and gets another each `every`; one connection at a time.
    fn provider(every: Duration) -> (String, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live/9.m3u8", listener.local_addr().unwrap());
        let (began, most, now) = (Instant::now(), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let seen = most.clone();
        std::thread::spawn(move || for stream in listener.incoming().flatten() {
            let (most, now) = (most.clone(), now.clone());
            std::thread::spawn(move || {
                let mut r = BufReader::new(stream.try_clone().unwrap());
                let mut w = stream;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 { return; }
                    let path = line.split(' ').nth(1).unwrap_or("").to_string();
                    while { line.clear(); r.read_line(&mut line).unwrap_or(0) > 2 } {}
                    most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                    let newest = 105 + (began.elapsed().as_secs_f64() / every.as_secs_f64()) as u64;
                    let body = match path.rsplit('/').next().unwrap().strip_suffix(".ts").and_then(|n| n.parse::<u64>().ok()) {
                        Some(n) if n + 6 > newest && n <= newest => Some(vec![n as u8; 100_000]),
                        Some(_) => None,
                        None => Some(format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{}\n{}", newest - 5, (newest - 5..=newest).map(|n| format!("#EXTINF:{},\n/hls/{n}.ts\n", every.as_secs_f64())).collect::<String>()).into_bytes()),
                    };
                    let (code, body) = body.map_or(("404 Gone", vec![]), |b| ("200 OK", b));
                    let sent = write!(w, "HTTP/1.1 {code}\r\nContent-Length: {}\r\n\r\n", body.len()).and_then(|_| w.write_all(&body));
                    now.fetch_sub(1, SeqCst);
                    if sent.is_err() { return; }
                }
            });
        });
        (url, seen)
    }

    fn numbers(s: &LiveStore) -> Vec<u64> { s.list().lines().filter_map(|l| l.strip_suffix(".ts")?.parse().ok()).collect() }

    fn pull(s: &LiveStore, n: u64) -> Result<Vec<u8>, Fail> {
        let (mut out, mut buf, t) = (Vec::new(), vec![0u8; 30_000], Instant::now());
        while s.size(n)?.is_none() { assert!(t.elapsed() < Duration::from_secs(10), "stuck at {n}"); }
        loop {
            assert!(t.elapsed() < Duration::from_secs(10), "stuck in {n}");
            match s.read(n, out.len(), &mut buf)? { Got::Bytes(k) => out.extend_from_slice(&buf[..k]), Got::Waiting => {} Got::End => return Ok(out) }
        }
    }

    #[test]
    fn a_live_stream_is_kept_past_what_the_provider_lists() {
        let (url, most) = provider(Duration::from_millis(150));
        let s = LiveStore::open(&url, "t", 64 << 20);
        assert!(s.ready(Duration::from_secs(5)));
        assert_eq!(numbers(&s)[..6], [0, 1, 2, 3, 4, 5]);
        // It begins near the newest, as a player does.
        for n in 3..16 {
            while *numbers(&s).last().unwrap() < n { std::thread::sleep(Duration::from_millis(20)); }
            assert_eq!(pull(&s, n).unwrap(), vec![(n + 100) as u8; 100_000], "piece {n}");
        }
        // Long gone at the provider, and here.
        assert_eq!(pull(&s, 4).unwrap()[0], 104);
        // Gone back, it goes on being kept.
        let newest = *numbers(&s).last().unwrap();
        std::thread::sleep(Duration::from_millis(900));
        assert!(*numbers(&s).last().unwrap() > newest + 2);
        assert_eq!(pull(&s, newest + 2).unwrap().len(), 100_000);
        assert_eq!(most.load(SeqCst), 1, "one connection's worth at a time");
    }

    #[test]
    fn the_oldest_goes_when_there_is_no_room() {
        let (url, _) = provider(Duration::from_millis(40));
        let s = LiveStore::open(&url, "t", 0);
        assert!(s.ready(Duration::from_secs(5)));
        lock(&s.0.state).limit = 1_000_000;
        let mut n = 3;
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until { match pull(&s, n) { Ok(_) => n += 1, Err(_) => n = *numbers(&s).last().unwrap() } }
        assert!(s.stats().0 <= 1_200_000, "{:?}", s.stats());
        let all = numbers(&s);
        assert!(all[0] > 3 && all.windows(2).all(|w| w[1] == w[0] + 1), "{all:?}");
        assert!(matches!(pull(&s, 0), Err(Fail::Status(404))));
        // Paused: what it hasn't read isn't thrown away for what comes.
        let at = n;
        let _ = pull(&s, at);
        std::thread::sleep(Duration::from_millis(1200));
        assert!(numbers(&s)[0] <= at && s.stats().0 <= 1_300_000, "{at}: {:?} {:?}", numbers(&s), s.stats());
    }

    /// A piece of MPEG-TS: `kind` of stream `pid`, with a part due at each of `times`.
    fn piece(streams: &[(u16, u8, Vec<i64>)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (pid, kind, times) in streams { for t in times {
            let mut p = vec![0x47, 0x40 | (pid >> 8) as u8, *pid as u8, 0x30, 7, 0, 0, 0, 0, 0, 0, 0];
            p.extend([0, 0, 1, *kind, 0, 0, 0x80, 0x80, 5]);
            p.extend([0x21 | (t >> 29 & 14) as u8, (t >> 22) as u8, (t >> 14 & 254) as u8 | 1, (t >> 7) as u8, (t << 1 & 254) as u8 | 1]);
            p.resize(188, 0xFF);
            out.extend(p);
        } }
        out
    }

    /// The rate is known from the first piece, so a TV's display is matched without playing any of it unseen.
    #[test]
    fn a_piece_tells_its_frame_rate_and_its_sound() {
        let every = |ticks: f64, n: usize| (0..n).map(|i| 8_000_000_000 + (i as f64 * ticks) as i64).collect::<Vec<_>>();
        // In decoding order, as they are sent.
        let sent = |mut t: Vec<i64>| { for c in t.chunks_exact_mut(3) { c.swap(0, 2); } t };
        let of = |ticks, n| frame_rate(&piece(&[(256, 0xE0, sent(every(ticks, n)))]));
        assert_eq!((of(3600.0, 48), of(1800.0, 96), of(3003.0, 60), of(1501.5, 120), of(3753.75, 60)), (Some(25.0), Some(50.0), Some(29.97), Some(59.94), Some(23.976)));
        assert_eq!((of(3600.0, 15), of(3750.0, 25), of(7200.0, 48)), (None, None, None), "too few, two that fit, and none that does");
        assert_eq!(frame_rate(&piece(&[(257, 0xBD, every(3600.0, 48))])), None);
        // Sound eighty seconds behind the picture, and none at all.
        let late = piece(&[(256, 0xE1, every(3600.0, 48)), (257, 0xBD, every(2880.0, 3).iter().map(|t| t - 80 * 90_000).collect())]);
        assert_eq!(told(&late), "e1: 48 from 0.0 to 1.9 s, bd: 3 from -80.0 to -79.9 s");
        assert_eq!((told(&piece(&[(256, 0xE0, every(3600.0, 2))])).as_str(), told(b"no").as_str()), ("e0: 2 from 0.0 to 0.0 s", "nothing timed"));
    }

    /// Its list comes and its pieces are refused: said within a moment, or the ring would turn for as long as the list came.
    #[test]
    fn pieces_that_are_refused_are_said_to_be() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/9.m3u8", listener.local_addr().unwrap());
        std::thread::spawn(move || for mut w in listener.incoming().flatten() {
            let mut r = BufReader::new(w.try_clone().unwrap());
            let mut line = String::new();
            let _ = r.read_line(&mut line);
            let list = line.contains("m3u8");
            while { line.clear(); r.read_line(&mut line).unwrap_or(0) > 2 } {}
            let (code, body) = if list { ("200 OK", "#EXTM3U\n#EXTINF:0.1,\n1.ts\n") } else { ("403 Forbidden", "") };
            let _ = write!(w, "HTTP/1.1 {code}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        });
        let s = LiveStore::open(&url, "t", 64 << 20);
        assert!(s.ready(Duration::from_secs(5)) && !s.unanswered());
        let t = Instant::now();
        let why = loop { match s.size(0) { Err(why) => break why, Ok(_) => assert!(t.elapsed() < Duration::from_secs(5), "never said") } };
        assert_eq!((why, s.refused_with()), (Fail::Status(403), 403));
    }

    #[test]
    fn a_list_that_cant_be_kept_is_left_to_the_player() {
        let at = "http://tv.example/a/b.m3u8?t=1";
        let plain = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXTINF:6.0,\nx.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:4.5,\n/y.ts\n";
        let (longest, all) = read_list(plain, at).unwrap();
        assert_eq!((longest, all.len(), all[0].url.as_str(), all[1].url.as_str(), all[1].theirs, all[1].apart), (6.0, 2, "http://tv.example/a/x.ts", "http://tv.example/y.ts", 8, true));
        for more in ["#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n", "#EXT-X-MAP:URI=\"i.mp4\"\n", "#EXT-X-ENDLIST\n", "#EXT-X-STREAM-INF:BANDWIDTH=1\nz.m3u8\n"] {
            assert!(read_list(&format!("{plain}{more}"), at).is_none(), "{more}");
        }
        assert!(read_list("<html>", at).is_none());
    }

    #[test]
    fn a_gap_and_a_new_count_are_breaks() {
        let l = |n: std::ops::Range<u64>| n.map(|theirs| Listed { theirs, seconds: 2.0, url: String::new(), apart: false }).collect::<Vec<_>>();
        let mut s = State::default();
        s.merge(2.0, l(100..104));
        s.merge(2.0, l(102..106));
        s.merge(2.0, l(110..112));
        s.merge(2.0, l(1..3));
        assert_eq!(s.pieces.iter().map(|p| (p.n, p.theirs, p.apart)).collect::<Vec<_>>(),
            [(0, 100, false), (1, 101, false), (2, 102, false), (3, 103, false), (4, 104, false), (5, 105, false), (6, 110, true), (7, 111, false), (8, 1, true), (9, 2, false)]);
    }
}
