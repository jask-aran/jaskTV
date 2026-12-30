//! The engine: one thread that talks to every peer, one that checks and writes pieces, and players that read from any
//! thread of their own. It starts with the first torrent and ends a while after the last was watched.
use crate::find::{self, random};
use crate::meta::{sha1, Hash, Magnet, Meta, BLOCK};
use crate::plan::{Got, Plan, Say, Side};
use crate::store::{self, Store};
use crate::wire;
use mio::net::TcpStream;
use mio::{Events, Interest, Poll, Token, Waker};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// How long a torrent has to say what's in it, and to bring the next piece.
const FIND: Duration = Duration::from_secs(45);
const PIECE: Duration = Duration::from_secs(120);
/// Unwatched for this long, a torrent lets its peers go; and then, with none left, the engine ends.
const REST: u64 = 90_000;
const END: u64 = 600_000;
const PEERS: usize = 60;
const DIALLING: usize = 40;
const DIAL: u64 = 5_000;
/// What others get while something is watched, in bytes a second.
const GIVE: f64 = 1_000_000.0;
const WAKE: Token = Token(usize::MAX);

pub struct Options {
    pub dir: PathBuf,
    /// The most that's kept on disk.
    pub keep: u64,
    /// The most memory for pieces that aren't whole yet.
    pub memory: u64,
    /// Ask the DHT too.
    pub dht: bool,
}

/// Something a torrent holds.
#[derive(Clone, Debug)]
pub struct File { pub index: usize, pub path: String, pub len: u64 }

#[derive(Default, Clone, Debug)]
pub struct Stats {
    pub peers: usize, pub known: usize, pub fetched: u64, pub given: u64, pub speed: f64,
    /// Of the file asked about: its size, what is here, and how far ahead of the reader it reaches without a gap.
    pub size: Option<u64>, pub have: Option<u64>, pub ahead: Option<u64>,
}

impl Stats {
    /// What a torrent running here is doing, by its hash as hex, and one of its files when asked.
    pub fn live(hash: &str, file: Option<usize>) -> Option<Stats> { live_stats(hash, file) }
}

/// Is a piece here: no, it was when we last looked, or yes, checked.
#[derive(Clone, Copy, PartialEq)]
enum Here { No, Before, Yes }

struct Now { store: Option<Arc<Store>>, here: Vec<Here>, stats: Stats, reads: HashMap<usize, u64> }

/// What a torrent's players and the engine's thread share.
struct Live { hash: Hash, now: Mutex<Now>, came: Condvar }

/// The live torrents of this process, by hash, so core can ask how one is doing without holding a player.
static LIVES: OnceLock<Mutex<HashMap<Hash, Weak<Live>>>> = OnceLock::new();

fn lives() -> &'static Mutex<HashMap<Hash, Weak<Live>>> { LIVES.get_or_init(Default::default) }

enum Order {
    Open { live: Arc<Live>, trackers: Vec<String>, peers: Vec<SocketAddr> },
    Peers(Hash, Vec<SocketAddr>),
    Read { hash: Hash, id: u64, piece: u32, last: u32 },
    Gone { hash: Hash, id: u64 },
    Checked { hash: Hash, piece: u32, right: bool, from: Vec<u32>, error: Option<String> },
    Block { peer: usize, id: u32, piece: u32, begin: u32, data: Vec<u8> },
    Forget(Hash),
    End,
}

enum Work { Keep { live: Arc<Live>, store: Arc<Store>, piece: u32, data: Vec<u8>, from: Vec<u32> }, Give { store: Arc<Store>, peer: usize, id: u32, piece: u32, begin: u32, len: u32 }, Save { dir: PathBuf, bits: Vec<u8> } }

#[derive(Clone)]
struct Line { orders: Sender<Order>, waker: Arc<Waker> }

impl Line { fn send(&self, o: Order) { let _ = self.orders.send(o); let _ = self.waker.wake(); } }

struct Inner { options: Options, line: Mutex<Option<Line>>, live: Mutex<HashMap<Hash, Arc<Live>>>, nodes: Arc<Mutex<Vec<SocketAddrV4>>>, next: std::sync::atomic::AtomicU64 }

#[derive(Clone)]
pub struct Engine(Arc<Inner>);

impl Engine {
    pub fn new(options: Options) -> Engine { Engine(Arc::new(Inner { options, line: Mutex::new(None), live: Default::default(), nodes: Default::default(), next: Default::default() })) }

    fn line(&self) -> Result<Line, String> {
        let mut line = self.0.line.lock().unwrap();
        if let Some(l) = line.as_ref() { return Ok(l.clone()); }
        let poll = Poll::new().map_err(|e| e.to_string())?;
        let waker = Arc::new(Waker::new(poll.registry(), WAKE).map_err(|e| e.to_string())?);
        let (orders, inbox) = channel();
        let new = Line { orders, waker };
        let (work, jobs) = channel();
        let answers = new.clone();
        let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| std::thread::Builder::new().name(name.into()).stack_size(1 << 20).spawn(f).map(drop).map_err(|e| e.to_string());
        spawn("torrent-disk", Box::new(move || disk(jobs, answers)))?;
        let me = self.clone();
        let own = new.clone();
        spawn("torrents", Box::new(move || Reactor { engine: me, poll, line: own, work, torrents: HashMap::new(), peers: vec![], ids: 0, start: Instant::now(), given: 0.0, me: { let mut id = *b"-JT0100-000000000000"; for (a, b) in id[8..].iter_mut().zip(random::<12>()) { *a = b'0' + b % 10; } id } }.run(inbox)))?;
        *line = Some(new.clone());
        Ok(new)
    }

    /// Whether anything of it runs.
    pub fn running(&self) -> bool { self.0.line.lock().unwrap().is_some() }

    pub fn open_magnet(&self, link: &str) -> Result<Torrent, String> {
        let m = Magnet::read(link).ok_or("it isn't a magnet")?;
        self.open(m.hash, m.trackers, m.peers, None)
    }

    pub fn open_torrent(&self, bytes: &[u8]) -> Result<Torrent, String> {
        let (meta, trackers) = Meta::from_torrent(bytes)?;
        self.open(meta.hash, trackers, vec![], Some(meta))
    }

    fn folder(&self, hash: &Hash) -> PathBuf { self.0.options.dir.join(crate::meta::hex(hash)) }

    fn open(&self, hash: Hash, mut trackers: Vec<String>, peers: Vec<SocketAddr>, meta: Option<Meta>) -> Result<Torrent, String> {
        let line = self.line()?;
        let live = {
            let mut all = self.0.live.lock().unwrap();
            all.entry(hash).or_insert_with(|| {
                let dir = self.folder(&hash);
                let saved = store::load(&dir);
                let (mut have, mut meta) = (vec![], meta);
                if let Some(s) = saved { have = s.have; for t in s.trackers { if !trackers.contains(&t) { trackers.push(t); } } if meta.is_none() { meta = Meta::from_info(&s.info).ok().filter(|m| m.hash == hash); } }
                else if let Some(m) = &meta { let _ = store::save_info(&dir, &m.info, &trackers); }
                let store = meta.map(|m| Arc::new(Store::new(&dir, Arc::new(m))));
                let here = store.as_ref().map(|s| (0..s.meta.hashes.len()).map(|i| if have.get(i) == Some(&true) { Here::Before } else { Here::No }).collect()).unwrap_or_default();
                Arc::new(Live { hash, now: Mutex::new(Now { store, here, stats: Stats::default(), reads: HashMap::new() }), came: Condvar::new() })
            }).clone()
        };
        {
            let mut all = lives().lock().unwrap();
            all.retain(|_, w| w.strong_count() > 0);
            all.insert(hash, Arc::downgrade(&live));
        }
        line.send(Order::Open { live: live.clone(), trackers, peers });
        Ok(Torrent { engine: self.clone(), live })
    }

    /// Lets go of what was watched longest ago until `more` bytes fit under the limit. What's being watched stays.
    pub fn make_room(&self, more: u64) {
        let mut all = store::kept(&self.0.options.dir);
        all.sort_by_key(|k| k.2);
        let mut held: u64 = all.iter().map(|k| k.1).sum();
        for (at, size, _) in all {
            if held.saturating_add(more) <= self.0.options.keep { return; }
            let mut live = self.0.live.lock().unwrap();
            let name = at.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let known = live.iter().find(|(h, _)| crate::meta::hex(*h) == name).map(|(h, l)| (*h, l.clone()));
            if let Some((hash, l)) = known {
                // One here, one in the list, one with the engine's thread: more than that is a player.
                if Arc::strong_count(&l) > 3 { continue; }
                live.remove(&hash);
                if let Some(s) = &l.now.lock().unwrap().store { s.close(); }
                if let Some(line) = self.0.line.lock().unwrap().as_ref() { line.send(Order::Forget(hash)); }
            }
            if std::fs::remove_dir_all(&at).is_ok() { held = held.saturating_sub(size); }
        }
    }

    pub fn stop(&self) { if let Some(l) = self.0.line.lock().unwrap().take() { l.send(Order::End); } self.0.live.lock().unwrap().clear(); }
}

pub struct Torrent { engine: Engine, live: Arc<Live> }

impl Torrent {
    pub fn hash(&self) -> String { crate::meta::hex(&self.live.hash) }

    fn store(&self) -> Result<Arc<Store>, String> {
        let (now, _) = self.live.came.wait_timeout_while(self.live.now.lock().unwrap(), FIND, |n| n.store.is_none()).unwrap();
        now.store.clone().ok_or_else(|| if now.stats.known == 0 { "nobody who has it was found".into() } else { "nobody who has it answered".into() })
    }

    /// What it holds, once somebody said.
    pub fn files(&self) -> Result<Vec<File>, String> {
        Ok(self.store()?.meta.files.iter().enumerate().filter(|(_, f)| !f.filler).map(|(index, f)| File { index, path: f.path.to_string_lossy().replace('\\', "/"), len: f.len }).collect())
    }

    pub fn stats(&self) -> Stats { self.live.now.lock().unwrap().stats.clone() }

    /// One of its files, from `from` on. It's fetched for as long as this is there.
    pub fn read(&self, index: usize, from: u64) -> Result<Reader, String> {
        let store = self.store()?;
        let f = store.meta.files.get(index).filter(|f| !f.filler).ok_or("it has no such file")?;
        let (start, len) = (f.offset, f.len);
        let id = self.engine.0.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut r = Reader { line: self.engine.line()?, live: self.live.clone(), store, start, len, at: from.min(len), id, file: index, piece: None };
        r.tell();
        Ok(r)
    }
}

/// What a torrent running here is doing, by its hash as hex, and one of its files when asked.
fn live_stats(hash: &str, file: Option<usize>) -> Option<Stats> {
    if hash.len() != 40 || !hash.is_ascii() { return None; }
    let mut h = [0u8; 20];
    for (i, b) in h.iter_mut().enumerate() { *b = u8::from_str_radix(&hash[i * 2..i * 2 + 2], 16).ok()?; }
    let live = lives().lock().unwrap().get(&h)?.upgrade()?;
    let now = live.now.lock().unwrap();
    let mut out = now.stats.clone();
    let (store, index) = match (&now.store, file) {
        (Some(store), Some(index)) => (store, index),
        _ => return Some(out),
    };
    let meta = &store.meta;
    let Some(f) = meta.files.get(index) else { return Some(out) };
    let piece_len = u64::from(meta.piece_len);
    let piece_here = |p: u64| usize::try_from(p).ok().and_then(|i| now.here.get(i)).is_some_and(|h| *h != Here::No);
    let (offset, len) = (f.offset, f.len);
    let first = offset / piece_len;
    let last = if len == 0 { first } else { (offset + len - 1) / piece_len };
    let mut have = 0u64;
    for p in first..=last {
        if piece_here(p) {
            let start = offset.max(p.saturating_mul(piece_len));
            let end = (offset + len).min((p + 1).saturating_mul(piece_len));
            have += end.saturating_sub(start);
        }
    }
    let at = now.reads.get(&index).copied().unwrap_or(0).min(len);
    let mut ahead = 0u64;
    if at < len {
        let abs = offset + at;
        let p = abs / piece_len;
        if piece_here(p) {
            let mut end = (p + 1).saturating_mul(piece_len).min(offset + len);
            while end < offset + len {
                let next = end / piece_len;
                if !piece_here(next) { break; }
                end = (next + 1).saturating_mul(piece_len).min(offset + len);
            }
            ahead = end.saturating_sub(abs);
        }
    }
    out.size = Some(len);
    out.have = Some(have);
    out.ahead = Some(ahead);
    Some(out)
}

/// A file as a player reads it: it waits for each part to be there.
pub struct Reader { line: Line, live: Arc<Live>, store: Arc<Store>, start: u64, len: u64, at: u64, id: u64, file: usize, piece: Option<u32> }

impl Reader {
    /// Says where the player is.
    fn tell(&mut self) -> u32 {
        self.live.now.lock().unwrap().reads.insert(self.file, self.at);
        let size = u64::from(self.store.meta.piece_len);
        let piece = ((self.start + self.at) / size) as u32;
        if self.piece != Some(piece) && self.at < self.len {
            self.piece = Some(piece);
            self.line.send(Order::Read { hash: self.live.hash, id: self.id, piece, last: ((self.start + self.len - 1) / size) as u32 });
        }
        piece
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.at >= self.len || buf.is_empty() { return Ok(0); }
        let piece = self.tell();
        let end = std::time::Instant::now() + PIECE;
        loop {
            let mut now = self.live.now.lock().unwrap();
            match now.here[piece as usize] {
                Here::Yes => break,
                Here::Before => {
                    drop(now);
                    let right = self.store.right(piece);
                    now = self.live.now.lock().unwrap();
                    now.here[piece as usize] = if right { Here::Yes } else { Here::No };
                    // Not what it was: it's fetched again.
                    if !right { drop(now); self.line.send(Order::Checked { hash: self.live.hash, piece, right: false, from: vec![], error: None }); }
                }
                Here::No => {
                    let left = end.saturating_duration_since(Instant::now());
                    if left.is_zero() { return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "nobody sent the next part")); }
                    drop(self.live.came.wait_timeout(now, left).unwrap());
                }
            }
        }
        let size = u64::from(self.store.meta.piece_len);
        let at = self.start + self.at;
        let n = (size - at % size).min(self.len - self.at).min(buf.len() as u64) as usize;
        self.store.read(at, &mut buf[..n])?;
        self.at += n as u64;
        self.live.now.lock().unwrap().reads.insert(self.file, self.at);
        Ok(n)
    }
}

impl Drop for Reader { fn drop(&mut self) { self.line.send(Order::Gone { hash: self.live.hash, id: self.id }); } }

/// Checks and writes pieces, and reads what others ask for.
fn disk(jobs: Receiver<Work>, answers: Line) {
    for job in jobs {
        match job {
            Work::Keep { live, store, piece, data, from } => {
                let (right, error) = match store.keep(piece, &data) { Ok(r) => (r, None), Err(e) => (false, Some(e.to_string())) };
                if right { live.now.lock().unwrap().here[piece as usize] = Here::Yes; live.came.notify_all(); }
                answers.send(Order::Checked { hash: live.hash, piece, right, from, error });
            }
            Work::Give { store, peer, id, piece, begin, len } => {
                let mut data = vec![0; len as usize];
                if store.read(u64::from(piece) * u64::from(store.meta.piece_len) + u64::from(begin), &mut data).is_ok() { answers.send(Order::Block { peer, id, piece, begin, data }); }
            }
            Work::Save { dir, bits } => if dir.is_dir() { let _ = store::save_have(&dir, &bits); },
        }
    }
}

struct Peer {
    sock: TcpStream,
    addr: SocketAddr,
    hash: Hash,
    side: Side,
    connected: bool,
    greeted: bool,
    since: u64,
    /// When it last said anything, and we did.
    heard: u64,
    said: u64,
    inbox: Vec<u8>,
    out: Vec<u8>,
    out_at: usize,
    fast: bool,
    their_meta: u8,
    interested: bool,
    wants_us: bool,
    letting: bool,
    asked_us: VecDeque<(u32, u32, u32)>,
    sent_us: u64,
}

struct Tor {
    live: Arc<Live>,
    dir: PathBuf,
    trackers: Vec<String>,
    plan: Option<Plan>,
    known: Vec<SocketAddr>,
    tried: HashMap<SocketAddr, (u64, u8)>,
    banned: HashSet<std::net::IpAddr>,
    /// What it holds, as it comes: each part, and when it was asked for.
    info: Vec<Option<Vec<u8>>>,
    info_len: usize,
    info_at: Vec<u64>,
    looked: Option<u64>,
    looks: u32,
    watched: u64,
    unsaved: u32,
    /// When which pieces are here was last kept. None: it's to be now.
    saved: Option<u64>,
    fetched: u64,
    given: u64,
    speed: f64,
    before: (u64, u64),
    failed: Option<u64>,
}

struct Reactor { engine: Engine, poll: Poll, line: Line, work: Sender<Work>, torrents: HashMap<Hash, Tor>, peers: Vec<Option<Peer>>, ids: u32, start: Instant, given: f64, me: [u8; 20] }

impl Reactor {
    fn now(&self) -> u64 { self.start.elapsed().as_millis() as u64 + 1 }

    fn run(mut self, inbox: Receiver<Order>) {
        let mut events = Events::with_capacity(512);
        let mut buf = vec![0u8; 256 << 10];
        let (mut ticked, mut quiet) = (0, self.now());
        // Peers with more to read than one turn is.
        let mut more: Vec<usize> = Vec::new();
        loop {
            let wait = if !more.is_empty() { 0 } else if self.peers.iter().flatten().next().is_some() { 50 } else { 250 };
            if self.poll.poll(&mut events, Some(Duration::from_millis(wait))).is_err() { std::thread::sleep(Duration::from_millis(5)); }
            while let Ok(o) = inbox.try_recv() { if let Order::End = o { self.save_all(); return; } self.order(o); }
            let mut read = std::mem::take(&mut more);
            for e in events.iter() {
                if e.token() == WAKE { continue; }
                let i = e.token().0;
                if (e.is_writable() || e.is_error()) && !self.writable(i) { self.drop_peer(i); continue; }
                if (e.is_readable() || e.is_read_closed()) && !read.contains(&i) { read.push(i); }
            }
            for i in read { match self.readable(i, &mut buf) { Some(true) => more.push(i), Some(false) => {} None => self.drop_peer(i) } }
            let now = self.now();
            if now >= ticked + 100 { ticked = now; self.tick(now); }
            if self.torrents.values().any(|t| now < t.watched + REST) { quiet = now; }
            if now > quiet + END {
                // Whoever comes now starts another.
                let mut line = self.engine.0.line.lock().unwrap();
                if let Ok(o) = inbox.try_recv() { drop(line); self.order(o); quiet = now; continue; }
                *line = None;
                self.engine.0.live.lock().unwrap().retain(|_, l| Arc::strong_count(l) > 2);
                drop(line);
                self.save_all();
                self.engine.make_room(0);
                return;
            }
        }
    }

    fn order(&mut self, o: Order) {
        let now = self.now();
        match o {
            Order::Open { live, trackers, peers } => {
                let hash = live.hash;
                let dir = self.engine.folder(&hash);
                let t = self.torrents.entry(hash).or_insert_with(|| Tor { live: live.clone(), dir, trackers: vec![], plan: None, known: vec![], tried: HashMap::new(), banned: HashSet::new(), info: vec![], info_len: 0, info_at: vec![], looked: None, looks: 0, watched: now, unsaved: 0, saved: Some(now), fetched: 0, given: 0, speed: 0.0, before: (0, now), failed: None });
                t.live = live;
                t.watched = now;
                for x in trackers { if !t.trackers.contains(&x) { t.trackers.push(x); t.looked = None; } }
                self.plan(hash);
                self.meet(hash, peers);
                self.look(hash, now);
            }
            Order::Peers(hash, peers) => self.meet(hash, peers),
            Order::Read { hash, id, piece, last } => {
                let Some(t) = self.torrents.get_mut(&hash) else { return };
                t.watched = now;
                t.failed = None;
                let Some(plan) = &mut t.plan else { return };
                let jumped = plan.read(id, piece, last);
                let mut say = Vec::new();
                for i in self.of(hash) {
                    let p = self.peers[i].as_mut().unwrap();
                    if jumped { say.clear(); self.torrents.get_mut(&hash).unwrap().plan.as_mut().unwrap().take_back(&mut p.side, &mut say); speak(p, &say); }
                    self.ask(i, now, false);
                }
                self.look(hash, now);
                self.dial(hash, now);
            }
            Order::Gone { hash, id } => if let Some(t) = self.torrents.get_mut(&hash) { t.watched = now; t.saved = None; if let Some(p) = &mut t.plan { p.gone(id, now); } },
            Order::Checked { hash, piece, right, from, error } => self.checked(hash, piece, right, &from, error),
            Order::Block { peer, id, piece, begin, data } => {
                let Some(p) = self.peers.get_mut(peer).and_then(Option::as_mut).filter(|p| p.side.id == id) else { return };
                wire::put_bytes(&mut p.out, 7, &[piece, begin], &data);
                if let Some(t) = self.torrents.get_mut(&p.hash) { t.given += data.len() as u64; }
                self.flush(peer);
            }
            Order::Forget(hash) => { self.torrents.remove(&hash); for i in self.of(hash) { self.drop_peer(i); } }
            Order::End => {}
        }
    }

    /// Once it's known what a torrent holds.
    fn plan(&mut self, hash: Hash) {
        let Some(t) = self.torrents.get_mut(&hash).filter(|t| t.plan.is_none()) else { return };
        let now = t.live.now.lock().unwrap();
        if let Some(s) = &now.store { t.plan = Some(Plan::new(s.meta.piece_len, s.meta.total, now.here.iter().map(|h| *h != Here::No).collect(), self.engine.0.options.memory)); }
    }

    fn of(&self, hash: Hash) -> Vec<usize> { self.peers.iter().enumerate().filter(|(_, p)| p.as_ref().is_some_and(|p| p.hash == hash)).map(|(i, _)| i).collect() }

    fn look(&mut self, hash: Hash, now: u64) {
        let live = self.peers.iter().flatten().filter(|p| p.hash == hash && p.greeted).count();
        let Some(t) = self.torrents.get_mut(&hash) else { return };
        let every = if t.plan.is_none() || live < 8 { 15_000 << t.looks.min(4) } else if live < 25 { 120_000 } else { 1_800_000 };
        if t.looked.is_some_and(|l| now < l + every) { return; }
        t.looked = Some(now);
        t.looks += 1;
        let (left, private) = { let n = t.live.now.lock().unwrap(); (n.store.as_ref().map_or(1, |s| s.meta.total), n.store.as_ref().is_some_and(|s| s.meta.info.windows(12).any(|w| w == b"7:privatei1e"))) };
        let line = self.line.clone();
        find::look(find::Ask { hash, me: self.me, left, got: 0, trackers: t.trackers.clone(), private, nodes: self.engine.0.nodes.clone(), dht: self.engine.0.options.dht }, Arc::new(move |p| line.send(Order::Peers(hash, p))));
    }

    fn meet(&mut self, hash: Hash, peers: Vec<SocketAddr>) {
        let Some(t) = self.torrents.get_mut(&hash) else { return };
        for p in peers { if t.known.len() < 2000 && !t.known.contains(&p) && !t.banned.contains(&p.ip()) { t.known.push(p); } }
        t.live.now.lock().unwrap().stats.known = t.known.len();
        self.dial(hash, self.now());
    }

    fn dial(&mut self, hash: Hash, now: u64) {
        let (mut all, mut open) = (0, 0);
        for p in self.peers.iter().flatten().filter(|p| p.hash == hash) { all += 1; if !p.greeted { open += 1; } }
        let Some(t) = self.torrents.get_mut(&hash) else { return };
        if now > t.watched + REST || (t.plan.as_ref().is_some_and(|p| !p.busy()) && all > 0) { return; }
        let with: HashSet<SocketAddr> = self.peers.iter().flatten().filter(|p| p.hash == hash).map(|p| p.addr).collect();
        let mut to = Vec::new();
        for a in t.known.iter().filter(|a| !with.contains(a)) {
            if all + to.len() >= PEERS || open + to.len() >= DIALLING { break; }
            // Tried before: again after a while, longer each time.
            if t.tried.get(a).is_some_and(|(at, n)| now < at + (20_000 << (*n).min(6))) { continue; }
            to.push(*a);
        }
        for a in to {
            let n = t.tried.get(&a).map_or(0, |x| x.1);
            t.tried.insert(a, (now, n + 1));
            let Ok(mut sock) = TcpStream::connect(a) else { continue };
            let i = self.peers.iter().position(Option::is_none).unwrap_or_else(|| { self.peers.push(None); self.peers.len() - 1 });
            if self.poll.registry().register(&mut sock, Token(i), Interest::READABLE | Interest::WRITABLE).is_err() { continue; }
            self.ids += 1;
            self.peers[i] = Some(Peer { sock, addr: a, hash, side: Side::new(self.ids), connected: false, greeted: false, since: now, heard: now, said: now, inbox: vec![], out: wire::hello(&hash, &self.me), out_at: 0, fast: false, their_meta: 0, interested: false, wants_us: false, letting: false, asked_us: VecDeque::new(), sent_us: 0 });
        }
    }

    fn drop_peer(&mut self, i: usize) {
        let Some(mut p) = self.peers.get_mut(i).and_then(Option::take) else { return };
        let _ = self.poll.registry().deregister(&mut p.sock);
        if let Some(t) = self.torrents.get_mut(&p.hash) {
            if p.sent_us > 0 { t.tried.insert(p.addr, (self.start.elapsed().as_millis() as u64, 0)); }
            if let Some(plan) = &mut t.plan { plan.release(&mut p.side); }
        }
        let now = self.now();
        for j in self.of(p.hash) { self.ask(j, now, false); }
    }

    fn writable(&mut self, i: usize) -> bool {
        let Some(p) = self.peers.get_mut(i).and_then(Option::as_mut) else { return true };
        if !p.connected {
            if !matches!(p.sock.take_error(), Ok(None)) { return false; }
            match p.sock.peer_addr() { Ok(_) => { p.connected = true; let _ = p.sock.set_nodelay(true); } Err(e) if e.kind() == std::io::ErrorKind::NotConnected => return true, Err(_) => return false }
        }
        write(p)
    }

    /// Sends what's waiting; a peer that can't be reached is dropped.
    fn flush(&mut self, i: usize) { if let Some(p) = self.peers[i].as_mut() { if p.connected { p.said = self.start.elapsed().as_millis() as u64; if !write(p) { self.drop_peer(i); } } } }

    /// Reads what came. Some(true): there's more. None: it's over with this one.
    fn readable(&mut self, i: usize, buf: &mut [u8]) -> Option<bool> {
        let now = self.now();
        let mut more = true;
        for _ in 0..8 {
            let p = match self.peers.get_mut(i)?.as_mut() { Some(p) => p, None => return Some(false) };
            match p.sock.read(buf) {
                Ok(0) => return None,
                Ok(n) => { p.heard = now; p.inbox.extend_from_slice(&buf[..n]); }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::NotConnected => { more = false; break; }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
            self.hear(i, now)?;
        }
        self.ask(i, now, false);
        Some(more && self.peers.get(i).is_some_and(Option::is_some))
    }

    /// Takes the messages out of what came.
    fn hear(&mut self, i: usize, now: u64) -> Option<()> {
        let mut inbox = std::mem::take(&mut self.peers[i].as_mut()?.inbox);
        let mut at = 0;
        let mut fine = true;
        if !self.peers[i].as_ref()?.greeted {
            if inbox.len() < 68 { self.peers[i].as_mut()?.inbox = inbox; return Some(()); }
            let p = self.peers[i].as_mut()?;
            let (ext, fast) = wire::read_hello(&inbox, &p.hash)?;
            // It's us.
            if inbox[48..68] == self.me { return None; }
            p.greeted = true;
            p.fast = fast;
            at = 68;
            let t = self.torrents.get(&p.hash)?;
            let n = t.live.now.lock().unwrap();
            if ext { wire::introduce(&mut p.out, n.store.as_ref().map(|s| s.meta.info.len())); }
            let any = n.here.iter().any(|h| *h == Here::Yes);
            if any { wire::put_bytes(&mut p.out, 5, &[], &store::bits(n.here.iter().map(|h| *h == Here::Yes), n.here.len())); } else if fast { wire::put(&mut p.out, 15, &[]); }
            drop(n);
            self.flush(i);
            self.peers[i].as_ref()?;
        }
        while inbox.len() >= at + 4 {
            let len = u32::from_be_bytes(inbox[at..at + 4].try_into().unwrap()) as usize;
            if len > wire::LONGEST { fine = false; break; }
            if inbox.len() < at + 4 + len { break; }
            if len > 0 && self.message(i, inbox[at + 4], &inbox[at + 5..at + 4 + len], now).is_none() { fine = false; break; }
            at += 4 + len;
        }
        if !fine { return None; }
        inbox.drain(..at);
        self.peers[i].as_mut()?.inbox = inbox;
        Some(())
    }

    fn message(&mut self, i: usize, id: u8, b: &[u8], now: u64) -> Option<()> {
        let p = self.peers[i].as_mut()?;
        let hash = p.hash;
        let t = self.torrents.get_mut(&hash)?;
        let word = |n: usize| b.get(n * 4..n * 4 + 4).map(|w| u32::from_be_bytes(w.try_into().unwrap()));
        match id {
            0 => { p.side.choked = true; if !p.fast { if let Some(plan) = &mut t.plan { plan.release(&mut p.side); } } }
            1 => p.side.choked = false,
            2 => p.wants_us = true,
            3 => p.wants_us = false,
            4 => p.side.has_one(word(0)?),
            5 => p.side.has_these(b),
            6 => { let (piece, begin, len) = (word(0)?, word(1)?, word(2)?); if p.letting && len <= 128 << 10 && p.asked_us.len() < 300 { p.asked_us.push_back((piece, begin, len)); } else if p.fast { wire::put(&mut p.out, 16, &[piece, begin, len]); } }
            7 => {
                let (piece, begin) = (word(0)?, word(1)?);
                let data = b.get(8..)?;
                p.sent_us += data.len() as u64;
                t.fetched += data.len() as u64;
                if let Got::Whole(piece, data, from) = t.plan.as_mut()?.got(&mut p.side, piece, begin, data, now) {
                    let store = t.live.now.lock().unwrap().store.clone()?;
                    let _ = self.work.send(Work::Keep { live: t.live.clone(), store, piece, data, from });
                }
            }
            8 => { let w = (word(0)?, word(1)?, word(2)?); p.asked_us.retain(|a| *a != w); }
            14 => p.side.has_all(),
            16 => { let (piece, begin) = (word(0)?, word(1)?); if let Some(plan) = &mut t.plan { plan.refused(&mut p.side, piece, begin); } }
            20 => match *b.first()? {
                0 => {
                    let said = wire::read_introduction(&b[1..]).unwrap_or_default();
                    p.their_meta = said.meta;
                    if said.reqq > 0 { p.side.reqq = said.reqq; }
                    if t.plan.is_none() && t.info_len == 0 && said.info > 0 && said.meta > 0 { t.info_len = said.info; t.info = vec![None; said.info.div_ceil(BLOCK as usize)]; t.info_at = vec![0; t.info.len()]; }
                }
                wire::META => {
                    let (kind, part, data) = wire::read_info(&b[1..])?;
                    if kind == 0 && p.their_meta > 0 {
                        let store = t.live.now.lock().unwrap().store.clone();
                        match store.as_ref().and_then(|s| s.meta.info.chunks(BLOCK as usize).nth(part as usize).map(|c| (s.meta.info.len(), c))) { Some((n, c)) => wire::give_info(&mut p.out, p.their_meta, part, n, c), None => wire::refuse_info(&mut p.out, p.their_meta, part) }
                    } else if kind == 1 && t.plan.is_none() { let data = data.to_vec(); self.info(hash, part as usize, data); }
                    else if kind == 2 { p.their_meta = 0; if let Some(a) = t.info_at.get_mut(part as usize) { *a = 0; } }
                }
                wire::PEX => { let new = wire::read_pex(&b[1..]); self.meet(hash, new); }
                _ => {}
            },
            _ => {}
        }
        Some(())
    }

    /// A part of what the torrent holds came. With all of it, it can begin.
    fn info(&mut self, hash: Hash, part: usize, data: Vec<u8>) {
        let Some(t) = self.torrents.get_mut(&hash) else { return };
        if part >= t.info.len() || data.len() != (t.info_len - part * BLOCK as usize).min(BLOCK as usize) { return; }
        t.info[part] = Some(data);
        if t.info.iter().any(Option::is_none) { return; }
        let all: Vec<u8> = t.info.drain(..).flatten().flatten().collect();
        t.info_len = 0;
        // Somebody made it up: it's asked for from the beginning.
        if sha1(&all) != hash { for i in self.of(hash) { if let Some(p) = &mut self.peers[i] { p.their_meta = 0; } } return; }
        match Meta::from_info(&all) {
            Ok(m) => {
                let _ = store::save_info(&t.dir, &m.info, &t.trackers);
                let mut n = t.live.now.lock().unwrap();
                n.here = vec![Here::No; m.hashes.len()];
                n.store = Some(Arc::new(Store::new(&t.dir, Arc::new(m))));
                drop(n);
                t.live.came.notify_all();
                self.plan(hash);
            }
            Err(e) => eprintln!("torrents: {e}"),
        }
    }

    /// Asks a peer for what's next: what the torrent holds, while that isn't known, and then its pieces.
    fn ask(&mut self, i: usize, now: u64, late: bool) {
        let Some(p) = self.peers.get_mut(i).and_then(Option::as_mut).filter(|p| p.greeted) else { return };
        let Some(t) = self.torrents.get_mut(&p.hash) else { return };
        let Some(plan) = &mut t.plan else {
            if p.their_meta > 0 {
                // From everyone at once, and again from another when it doesn't come.
                if let Some(k) = (0..t.info.len()).find(|k| t.info[*k].is_none() && (t.info_at[*k] == 0 || now > t.info_at[*k] + 1500)) { t.info_at[k] = now; wire::ask_info(&mut p.out, p.their_meta, k as u32); }
            }
            return self.flush(i);
        };
        if t.failed.is_some_and(|f| now < f + 10_000) { return; }
        let want = if p.interested && p.side.waiting() > 0 { true } else { plan.wants(&p.side) };
        if want != p.interested { p.interested = want; wire::put(&mut p.out, if want { 2 } else { 3 }, &[]); }
        let mut say = Vec::new();
        plan.fill(&mut p.side, now, late, &mut say);
        speak(p, &say);
        if !p.out.is_empty() { self.flush(i); }
    }

    fn checked(&mut self, hash: Hash, piece: u32, right: bool, from: &[u32], error: Option<String>) {
        let now = self.now();
        let Some(t) = self.torrents.get_mut(&hash) else { return };
        let Some(plan) = &mut t.plan else { return };
        // The disk is full, or gone: not the peers' fault, and no use to go on right away.
        if let Some(e) = error { eprintln!("torrents: a part couldn't be written: {e}"); plan.checked(piece, false, &[]); t.failed = Some(now); return; }
        if from.is_empty() { plan.lost(piece); return; }
        let bad = plan.checked(piece, right, from);
        if right { t.unsaved += 1; }
        let who = self.of(hash);
        if let Some(b) = bad {
            for i in &who { let p = self.peers[*i].as_ref().unwrap(); if p.side.id == b { let ip = p.addr.ip(); self.torrents.get_mut(&hash).unwrap().banned.insert(ip); self.drop_peer(*i); break; } }
        }
        if right { for i in who { if let Some(p) = self.peers[i].as_mut().filter(|p| p.greeted && !p.side.has(piece)) { wire::put(&mut p.out, 4, &[piece]); } } }
    }

    fn tick(&mut self, now: u64) {
        let hashes: Vec<Hash> = self.torrents.keys().copied().collect();
        for hash in hashes {
            let who = self.of(hash);
            let t = self.torrents.get_mut(&hash).unwrap();
            if t.plan.as_ref().is_some_and(Plan::watched) { t.watched = now; }
            let rest = now > t.watched + REST;
            if now >= t.before.1 + 1000 { t.speed = (t.fetched - t.before.0) as f64 * 1000.0 / (now - t.before.1) as f64; t.before = (t.fetched, now); }
            if t.unsaved > 0 && (t.saved.is_none_or(|s| now > s + 2_000) || rest) {
                t.unsaved = 0;
                t.saved = Some(now);
                let n = t.live.now.lock().unwrap();
                let _ = self.work.send(Work::Save { dir: t.dir.clone(), bits: store::bits(n.here.iter().map(|h| *h != Here::No), n.here.len()) });
            }
            { let s = &mut t.live.now.lock().unwrap().stats; s.peers = who.iter().filter(|i| self.peers[**i].as_ref().is_some_and(|p| p.greeted)).count(); (s.fetched, s.given, s.speed) = (t.fetched, t.given, t.speed); }
            let mut out = Vec::new();
            for i in &who {
                let p = self.peers[*i].as_mut().unwrap();
                if let Some(plan) = &mut t.plan { plan.tick(&mut p.side, now); }
                // Not there, doesn't answer, silent for long, or it isn't watched any more.
                if rest || (!p.greeted && now > p.since + DIAL) || now > p.heard + 150_000 || (p.side.silent && now > p.heard + 30_000) { out.push(*i); }
                else if p.greeted && now > p.said + 100_000 { p.out.extend_from_slice(&[0; 4]); }
            }
            // With everyone's place taken, one that gives nothing makes way for one that wasn't tried.
            if who.len() >= PEERS && now % 10_000 < 100 { if let Some(i) = who.iter().filter(|i| self.peers[**i].as_ref().is_some_and(|p| p.greeted && p.sent_us == 0 && now > p.since + 30_000)).min_by_key(|i| self.peers[**i].as_ref().unwrap().since) { out.push(*i); } }
            if let Some(plan) = &mut t.plan { plan.speed = who.iter().filter_map(|i| self.peers[*i].as_ref()).filter(|p| !p.side.choked && !p.side.silent).map(|p| p.side.rate).sum(); }
            for i in out { self.drop_peer(i); }
            if rest { continue; }
            // The quick ones first: they get what's late.
            let mut who = self.of(hash);
            who.sort_by(|a, b| self.peers[*b].as_ref().unwrap().side.rate.total_cmp(&self.peers[*a].as_ref().unwrap().side.rate));
            for i in &who { self.ask(*i, now, true); }
            self.look(hash, now);
            self.dial(hash, now);
            if now % 5_000 < 100 { self.let_in(hash); }
        }
        self.give(now);
    }

    /// Who may fetch from us: those that give the most, and one by chance.
    fn let_in(&mut self, hash: Hash) {
        let mut who: Vec<usize> = self.of(hash).into_iter().filter(|i| self.peers[*i].as_ref().is_some_and(|p| p.greeted && p.wants_us)).collect();
        who.sort_by_key(|i| std::cmp::Reverse(self.peers[*i].as_ref().unwrap().side.rate as u64));
        if who.len() > 5 { let lucky = 5 + random::<1>()[0] as usize % (who.len() - 5); who.swap(5, lucky); }
        for i in self.of(hash) {
            let p = self.peers[i].as_mut().unwrap();
            let on = who.iter().take(6).any(|w| *w == i);
            if on != p.letting && p.greeted { p.letting = on; if !on { p.asked_us.clear(); } wire::put(&mut p.out, if on { 1 } else { 0 }, &[]); }
            self.flush(i);
        }
    }

    fn give(&mut self, _: u64) {
        self.given = (self.given + GIVE / 10.0).min(GIVE / 2.0);
        let mut any = true;
        while self.given > 0.0 && any {
            any = false;
            for i in 0..self.peers.len() {
                let Some(p) = self.peers[i].as_mut().filter(|p| p.out.len() < 256 << 10) else { continue };
                let Some((piece, begin, len)) = p.asked_us.pop_front() else { continue };
                let Some(t) = self.torrents.get(&p.hash) else { continue };
                let n = t.live.now.lock().unwrap();
                let Some(s) = n.store.clone().filter(|s| n.here.get(piece as usize) == Some(&Here::Yes) && begin.checked_add(len).is_some_and(|e| e <= s.meta.size(piece))) else { continue };
                drop(n);
                let _ = self.work.send(Work::Give { store: s, peer: i, id: p.side.id, piece, begin, len });
                self.given -= f64::from(len);
                any = true;
                if self.given <= 0.0 { break; }
            }
        }
    }

    fn save_all(&mut self) {
        for t in self.torrents.values() { let n = t.live.now.lock().unwrap(); if n.store.is_some() && t.dir.is_dir() { let _ = store::save_have(&t.dir, &store::bits(n.here.iter().map(|h| *h != Here::No), n.here.len())); } }
    }
}

fn speak(p: &mut Peer, say: &[Say]) {
    for s in say { match *s { Say::Ask { piece, begin, len } => wire::put(&mut p.out, 6, &[piece, begin, len]), Say::Never { piece, begin, len } => wire::put(&mut p.out, 8, &[piece, begin, len]) } }
}

/// Sends as much as goes now.
fn write(p: &mut Peer) -> bool {
    while p.out_at < p.out.len() {
        match p.sock.write(&p.out[p.out_at..]) {
            Ok(0) => return false,
            Ok(n) => p.out_at += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => { if p.out_at > 1 << 20 { p.out.drain(..p.out_at); p.out_at = 0; } return true; }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
    p.out.clear();
    p.out_at = 0;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_torrent_reports_what_is_here_and_how_far_ahead_without_a_gap() {
        let dir = std::env::temp_dir().join(format!("jasktv-torrent-stats-{}-{}", std::process::id(), random::<4>().iter().map(|b| *b as u32).sum::<u32>()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut info = b"d6:lengthi40000e4:name4:file12:piece lengthi16384e6:pieces60:".to_vec();
        info.extend(std::iter::repeat_n(0u8, 60));
        info.push(b'e');
        let torrent = [b"d4:info".as_slice(), &info, b"e"].concat();
        let engine = Engine::new(Options { dir: dir.clone(), keep: 0, memory: 0, dht: false });
        let t = engine.open_torrent(&torrent).unwrap();
        let hash = t.hash();
        {
            let mut now = t.live.now.lock().unwrap();
            now.here = vec![Here::Yes, Here::Yes, Here::No];
            now.reads.insert(0, 5_000);
            now.stats.peers = 3;
            now.stats.known = 12;
        }
        let live = Stats::live(&hash, Some(0)).unwrap();
        assert_eq!((live.peers, live.known, live.size, live.have, live.ahead), (3, 12, Some(40_000), Some(32_768), Some(27_768)));
        t.live.now.lock().unwrap().reads.insert(0, 33_000);
        assert_eq!(Stats::live(&hash, Some(0)).unwrap().ahead, Some(0), "a gap stops the lead");
        engine.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
