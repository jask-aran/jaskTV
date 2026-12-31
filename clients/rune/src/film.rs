//! The film being played, in memory: its bytes as the provider sends them, some behind what the player has read and
//! more ahead, filled over the one connection (remote.rs) by a thread of its own. Every player reads through it
//! (FFmpeg by the hooks below, ExoPlayer by Provider.kt), so a skip to anywhere in it costs nothing, and how much
//! memory it takes is the user's choice (Settings, Playback).
//!
//! Stopping writes what surrounds the position to disk, with the parts a player opens a file by. Playing it again
//! starts from that at once, while the connection is made behind it.
//!
//! A film that plays doesn't end with its connection. What there is goes on being played while it is asked for again, the
//! player says so (`Line`), and only one with nothing left to play stands still.
#![cfg_attr(not(any(windows, target_os = "android")), allow(dead_code))]

use crate::in_use::Line;
use crate::remote::{Fail, Got, Remote};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const BLOCK: u64 = 256 * 1024;
/// The longest a read or a head waits before saying "nothing yet".
const SLICE: Duration = Duration::from_millis(100);
/// What opening the file read (its header and index) stays in memory, up to this much, so a skip never asks for it again.
const PINNED: usize = 96;
/// A kept film starts this long before the position: a player starts from the picture everything after refers to.
const LEAD: f64 = 10.0;
const MAGIC: &[u8; 8] = b"JTVFILM1";
/// What one kept film may take on disk, and how many are kept.
const SAVED: (u64, usize) = if cfg!(target_os = "android") { (96 << 20, 4) } else { (128 << 20, 10) };

/// How long an answer that can't be this film is taken for a passing one while it plays: a provider whose stream is taken
/// may send a clip that says so, or nothing it means.
const PASSING: Duration = if cfg!(test) { Duration::from_millis(800) } else { Duration::from_secs(20) };

type Block = Arc<Vec<u8>>;

struct State {
    size: Option<u64>,
    blocks: BTreeMap<u64, Block>,
    /// Those opening read, never given up. They may be part of a block: as much as was read is as much as is needed.
    pins: BTreeSet<u64>,
    /// Where the player reads next.
    want: u64,
    /// Where its last jump went.
    jumped: u64,
    /// (seconds, byte): with everything up to `byte` read, the player had the film up to there.
    marks: Vec<(f64, u64)>,
    playing: bool,
    position: f64,
    duration: f64,
    limit: u64,
    /// Never more than this many seconds ahead.
    ahead: f64,
    /// Blocks still being read from disk.
    coming: Range<u64>,
    from_disk: bool,
    failed: Option<Fail>,
    /// Since when it can't be read on, though it plays.
    lost: Option<Instant>,
    /// Since when the player has waited for what isn't there.
    dry: Option<Instant>,
    /// Since when the provider has said it is busy.
    busy: Option<Instant>,
    /// The status of the last answer that wasn't the film; none since anything of it came.
    said: Option<u16>,
    /// It can't be read this way at all.
    refused: bool,
    network: u64,
    connections: u32,
    jumps_kept: u32,
    quit: bool,
    /// How many read it: the player, or a TV that is given it from here.
    users: u32,
    /// It changes hands: its connection stays until then, though nobody reads it for a moment.
    held_until: Option<Instant>,
}

struct Shared { file: Option<PathBuf>, state: Mutex<State>, moved: Condvar }

/// The film's numbers for the stats and the seek bar.
#[derive(Clone, Copy, Default, Debug)]
pub struct Stats {
    pub held: u64,
    pub limit: u64,
    pub network: u64,
    /// Seconds in memory past what the player has read, by the file's average rate.
    pub ahead: f64,
}

pub struct Film(Arc<Shared>);

/// Those being played, so quitting or going to the background can keep them.
static OPEN: Mutex<Vec<(String, Arc<Shared>)>> = Mutex::new(Vec::new());

/// Whether a film (its media key, as in an address) comes from a playlist, which has one stream.
fn one_stream(key: &str) -> bool { ["movie%7C", "ep%7C", "past%7C"].iter().any(|kind| key.starts_with(kind)) }

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }

impl State {
    fn len_of(&self, block: u64) -> usize { self.size.map_or(BLOCK, |s| s.saturating_sub(block * BLOCK).min(BLOCK)) as usize }
    fn whole(&self, block: u64) -> bool {
        self.coming.contains(&block) || self.blocks.get(&block).is_some_and(|b| b.len() >= self.len_of(block))
    }
    fn rate(&self) -> Option<f64> { Some(self.size? as f64 / self.duration).filter(|r| self.duration > 1.0 && r.is_finite()) }

    /// How far off a block is: one behind counts double, which settles at a third behind and two thirds ahead.
    fn far(&self, block: u64) -> u64 {
        let here = self.want / BLOCK;
        if block >= here { block - here } else { (here - block) * 2 }
    }

    fn line(&self) -> Option<Line> {
        let (since, busy) = self.lost.map(|at| (at, false)).or(self.busy.map(|at| (at, true)))?;
        let at = self.busy.map_or(since, |b| b.min(since));
        Some(Line { since: at.elapsed(), busy: busy || self.busy.is_some(), dry: self.dry.is_some_and(|d| d.elapsed() > Duration::from_millis(400)) })
    }

    /// The first byte worth fetching, having made room for it.
    /// It plays, or is about to from what was kept of it.
    fn under_way(&self) -> bool { self.playing || self.from_disk }

    fn next(&mut self) -> Option<u64> {
        let end = match self.rate() {
            Some(rate) => self.want.saturating_add((rate * self.ahead) as u64),
            None => self.want + (64 << 20),
        }.min(self.size.unwrap_or(u64::MAX));
        let mut block = self.want / BLOCK;
        while block * BLOCK < end && self.whole(block) { block += 1; }
        if block * BLOCK >= end { return None; }
        if let Some(b) = self.blocks.get(&block) { return Some(block * BLOCK + b.len() as u64); }
        while self.loose() + BLOCK > self.limit {
            // The furthest off is at one end or the other.
            let first = *self.blocks.keys().find(|b| !self.pins.contains(b))?;
            let last = *self.blocks.keys().rev().find(|b| !self.pins.contains(b))?;
            let worst = if self.far(first) >= self.far(last) { first } else { last };
            if self.far(worst) <= self.far(block) { return None; }
            self.blocks.remove(&worst);
        }
        Some(block * BLOCK)
    }

    /// FFmpeg reads the index only at the first skip: a short read near either end of the file that played nothing.
    fn pin_index(&mut self) {
        let edge = self.size.unwrap_or(0) / 50;
        let near = self.want < edge || self.jumped > self.size.unwrap_or(0) - edge;
        if !near || !self.marks.is_empty() || self.want.saturating_sub(self.jumped) > 8 << 20 { return; }
        for block in self.jumped / BLOCK..self.want.div_ceil(BLOCK) {
            if self.pins.len() < PINNED && self.blocks.contains_key(&block) { self.pins.insert(block); }
        }
    }

    /// The bytes that count towards the limit.
    fn loose(&self) -> u64 { self.blocks.len().saturating_sub(self.pins.len()) as u64 * BLOCK }

    /// Drops the unpinned blocks farthest from where the player reads until what is left fits the limit.
    fn trim(&mut self) {
        while self.loose() > self.limit {
            let Some(worst) = self.blocks.keys().filter(|b| !self.pins.contains(b)).max_by_key(|b| self.far(**b)) else { break };
            let worst = *worst;
            self.blocks.remove(&worst);
        }
    }

    fn add(&mut self, at: u64, bytes: &[u8]) {
        let (block, offset) = (at / BLOCK, (at % BLOCK) as usize);
        let into = Arc::make_mut(self.blocks.entry(block).or_insert_with(|| Arc::new(Vec::with_capacity(BLOCK as usize))));
        if into.len() == offset { into.extend_from_slice(bytes); }
    }

    /// Copies what there is at `at`.
    fn copy(&self, at: u64, buf: &mut [u8]) -> usize {
        let Some(b) = self.blocks.get(&(at / BLOCK)) else { return 0 };
        let from = (at % BLOCK) as usize;
        let n = b.len().saturating_sub(from).min(buf.len());
        if n > 0 { buf[..n].copy_from_slice(&b[from..from + n]); }
        n
    }

    /// What to keep of it: the pinned blocks, and those from a little before the position on.
    fn keeping(&self) -> Option<(u64, Vec<(u64, Block)>, Vec<(u64, Block)>)> {
        let size = self.size?;
        let from = self.marks.iter().rev().find(|(t, _)| *t <= self.position - LEAD).map_or(self.jumped, |m| m.1) / BLOCK;
        let pinned: Vec<_> = self.pins.iter().filter_map(|b| Some((*b, self.blocks.get(b)?.clone()))).collect();
        let room = (SAVED.0 / BLOCK) as usize - pinned.len();
        let mut run = Vec::new();
        for block in from.. {
            if block * BLOCK >= size || run.len() >= room { break; }
            let Some(d) = self.blocks.get(&block).filter(|d| d.len() == self.len_of(block)) else { break };
            run.push((block, d.clone()));
        }
        (!run.is_empty()).then_some((size, pinned, run))
    }
}

impl Shared {
    /// Writes it to disk, or removes what was kept of a film that is over or barely begun.
    fn keep(&self) {
        let Some(file) = &self.file else { return };
        let (kept, over) = {
            let st = lock(&self.state);
            // Closed before it began: what was kept before is still right.
            if !st.playing { return; }
            (st.keeping(), st.duration > 0.0 && st.position > st.duration * 0.95 || st.position < 10.0)
        };
        if over { let _ = std::fs::remove_file(file); return; }
        let Some((size, pinned, run)) = kept else { return };
        if let Err(e) = write(file, size, &pinned, &run) { eprintln!("jasktv: the film wasn't kept: {e}"); return; }
        if let Some(dir) = file.parent() { prune(dir); }
    }

    /// `one`: of a playlist that has one stream.
    fn fill(&self, url: String, to: String, delay: Duration, one: bool) {
        // A playlist's one stream can stay taken for minutes after a film elsewhere has stopped (the player says so
        // meanwhile). An add-on's copy that is busy has others to go to.
        let anew = || Remote::new(&url, crate::remote::USER_AGENT).map(|mut r| { if one { r.patience = Duration::from_secs(3600); } r });
        let Some(mut remote) = anew() else {
            lock(&self.state).refused = true;
            self.moved.notify_all();
            return;
        };
        remote.leads_to(&to);
        // Connections of those before, and how often it was asked for again.
        let (mut before, mut tries) = ((0, 0), 0u64);
        let mut buf = vec![0u8; 64 * 1024];
        let mut st = lock(&self.state);
        let until = Instant::now() + delay;
        while !st.quit && Instant::now() < until { st = self.wait(st, Duration::from_millis(50)); }
        loop {
            if st.users == 0 && st.held_until.is_none_or(|until| Instant::now() > until) { st.quit = true; }
            if st.quit {
                drop(st);
                lock(&OPEN).retain(|(_, o)| !std::ptr::eq(&**o, self));
                return;
            }
            // After a failure, only when the player needs what isn't there.
            let at = if st.failed.is_none() && !st.refused { st.next() } else { None };
            let Some(at) = at else { st = self.wait(st, Duration::from_millis(500)); continue; };
            drop(st);
            let room = (BLOCK - at % BLOCK).min(buf.len() as u64) as usize;
            let got = remote.read(at, &mut buf[..room]);
            st = lock(&self.state);
            (st.connections, st.jumps_kept, st.busy) = (before.0 + remote.connections, before.1 + remote.jumps_kept, remote.busy_since);
            let passing = st.under_way() && st.lost.is_none_or(|at| at.elapsed() < PASSING || (st.playing && st.dry.is_none()));
            // A clip instead of the film, which says that the stream is taken. One of its own size is a newer copy: that is
            // taken as it is, as a second connection would be refused for as long as this one is counted.
            let other = remote.size().is_some_and(|size| st.size.is_some_and(|s| size < s / 4));
            // A film is only given up for good for what a later answer won't change, and 409 is core's: another device has it.
            let lost = match got {
                _ if other => passing,
                Ok(Got::End) | Err(Fail::Network) => st.under_way(),
                Err(Fail::Status(409)) => false,
                Err(Fail::Unsupported | Fail::Status(401 | 404 | 410)) => passing,
                Err(Fail::Status(_)) => st.under_way(),
                Ok(_) => false,
            };
            if lost {
                if let Err(Fail::Status(code)) = got { st.said = Some(code); }
                if st.lost.is_none() { eprintln!("jasktv: the film's connection is lost ({}); what there is plays on", if other { "a clip came instead".into() } else { format!("{got:?}") }); }
                st.lost.get_or_insert_with(Instant::now);
                before = (st.connections, st.jumps_kept);
                // Its address may have run out: from the start, to where that leads now.
                if let Some(r) = anew() { remote = r; }
                self.moved.notify_all();
                tries += 1;
                let until = Instant::now() + if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(tries.min(5)) };
                while !st.quit && Instant::now() < until { st = self.wait(st, until.saturating_duration_since(Instant::now())); }
                continue;
            }
            if let Some(size) = remote.size() && st.size != Some(size) {
                let another = st.size.replace(size).is_some();
                self.moved.notify_all();
                // The first answer has the size and the first bytes, which came off the connection and are kept.
                if another {
                    // What was kept is of another file: start over, and have the player do so too.
                    if let Some(file) = &self.file { let _ = std::fs::remove_file(file); }
                    st.blocks.clear();
                    st.pins.clear();
                    st.coming = 0..0;
                    (st.from_disk, st.playing, st.want, st.lost) = (false, false, 0, None);
                    st.failed = Some(Fail::Network);
                    continue;
                }
            }
            match got {
                Ok(Got::Bytes(n)) => {
                    if let Some(at) = st.lost.take() { eprintln!("jasktv: the film comes again, after {:.0} s", at.elapsed().as_secs_f64()); }
                    (st.said, tries) = (None, 0);
                    st.add(at, &buf[..n]); st.network += n as u64; self.moved.notify_all();
                }
                Ok(Got::Waiting) => {}
                Ok(Got::End) => { st.failed = Some(Fail::Network); self.moved.notify_all(); }
                Err(Fail::Unsupported) => { st.refused = true; self.moved.notify_all(); }
                Err(why) => { if let Fail::Status(code) = why { st.said = Some(code); } st.failed = Some(why); self.moved.notify_all(); }
            }
        }
    }

    fn wait<'a>(&self, st: MutexGuard<'a, State>, time: Duration) -> MutexGuard<'a, State> {
        self.moved.wait_timeout(st, time).unwrap_or_else(|e| e.into_inner()).0
    }
}

impl Film {
    /// Opens the film `key` (a media key, which names what is kept of it) at `url`, which leads to `to`, using up to
    /// `limit` bytes. The connection is made after `delay`.
    pub fn open(key: &str, url: &str, to: &str, limit: u64, delay: Duration) -> Film { Film::open_at(dir(), key, url, to, limit, delay) }

    #[cfg(test)]
    fn open_in(dir: Option<PathBuf>, key: &str, url: &str, limit: u64, delay: Duration) -> Film { Film::open_at(dir, key, url, url, limit, delay) }

    fn open_at(dir: Option<PathBuf>, key: &str, url: &str, to: &str, limit: u64, delay: Duration) -> Film {
        // It comes back from a TV, or one that changed hands is given up for another.
        for (k, s) in lock(&OPEN).iter() {
            let mut st = lock(&s.state);
            if st.held_until.is_none() || st.quit { continue; }
            if k == key && st.failed.is_none() && !st.refused {
                (st.users, st.held_until, st.dry, st.limit) = (st.users + 1, None, None, limit.max(8 * BLOCK));
                st.marks.clear();
                drop(st);
                return Film(s.clone());
            }
            if st.users == 0 { st.quit = true; s.moved.notify_all(); }
        }
        let file = dir.map(|d| d.join(name(key)));
        let mut st = State { size: None, blocks: BTreeMap::new(), pins: BTreeSet::new(), want: 0, jumped: 0, marks: vec![], playing: false,
            position: 0.0, duration: 0.0, limit: limit.max(8 * BLOCK), ahead: 300.0, coming: 0..0, from_disk: false, failed: None, lost: None, dry: None, busy: None, said: None, refused: false,
            network: 0, connections: 0, jumps_kept: 0, quit: false, users: 1, held_until: None };
        let rest = file.as_deref().and_then(|f| load(f, &mut st));
        let shared = Arc::new(Shared { file, state: Mutex::new(st), moved: Condvar::new() });
        if let Some((from, blocks)) = rest {
            let s = shared.clone();
            std::thread::Builder::new().name("film-load".into()).spawn(move || load_rest(&s, from, blocks)).ok();
        }
        let (s, url, to, one) = (shared.clone(), url.to_string(), to.to_string(), one_stream(key));
        std::thread::Builder::new().name("film".into()).spawn(move || s.fill(url, to, delay, one)).ok();
        lock(&OPEN).push((key.to_string(), shared.clone()));
        Film(shared)
    }

    pub fn size(&self) -> Option<u64> { lock(&self.0.state).size }

    /// The answer it last failed on, as the player's errors put it: "5XX" is a busy provider, asked again.
    pub fn said(&self) -> Option<String> {
        lock(&self.0.state).said.map(|code| if code == 429 || code >= 500 { format!("5XX: {code}") } else { format!("HTTP {code}") })
    }

    /// Waits a moment for the film's size to be known; `Bytes(0)` once it is.
    pub fn head(&self) -> Result<Got, Fail> {
        let st = lock(&self.0.state);
        if st.size.is_some() { return Ok(Got::Bytes(0)); }
        let mut st = self.0.wait(st, SLICE);
        if st.size.is_some() { return Ok(Got::Bytes(0)); }
        trouble(&mut st).map_or(Ok(Got::Waiting), Err)
    }

    /// Reads from `at`, waiting a moment when it isn't there.
    pub fn read(&self, at: u64, buf: &mut [u8]) -> Result<Got, Fail> {
        if buf.is_empty() { return Ok(Got::Bytes(0)); }
        let until = Instant::now() + SLICE;
        let mut st = lock(&self.0.state);
        loop {
            if st.quit { return Err(Fail::Network); }
            if st.size.is_some_and(|s| at >= s) { return Ok(Got::End); }
            let block = at / BLOCK;
            let n = st.copy(at, buf);
            // The header or the index again: the film goes on being filled where it was.
            if n > 0 && st.pins.contains(&block) && at.abs_diff(st.want) > BLOCK { return Ok(Got::Bytes(n)); }
            if at.abs_diff(st.want) > 1 << 20 { st.pin_index(); st.jumped = at; st.marks.clear(); }
            st.want = at + n as u64;
            if n > 0 {
                st.dry = None;
                // The header and the index: all it reads before there is a film to play.
                if !st.playing && st.pins.len() < PINNED { st.pins.insert(block); }
                self.0.moved.notify_all();
                return Ok(Got::Bytes(n));
            }
            self.0.moved.notify_all();
            if let Some(why) = trouble(&mut st) { return Err(why); }
            let now = Instant::now();
            if now >= until { st.dry.get_or_insert(now); return Ok(Got::Waiting); }
            st = self.0.wait(st, until - now);
        }
    }

    /// What is wrong with its connection, while it plays or is to.
    pub fn line(&self) -> Option<Line> { lock(&self.0.state).line() }

    /// Where playback is, and up to where the player has read the film (seconds).
    pub fn mark(&self, position: f64, read_to: f64, duration: f64) {
        let mut st = lock(&self.0.state);
        (st.position, st.duration) = (position, if duration.is_finite() { duration.max(0.0) } else { 0.0 });
        if read_to <= position + 0.2 { return; }
        st.playing = true;
        if st.marks.last().is_none_or(|m| read_to > m.0 + 0.5) {
            let want = st.want;
            st.marks.push((read_to, want));
            if st.marks.len() > 2000 { st.marks.drain(..1000); }
        }
    }

    pub fn set_limit(&self, bytes: u64) {
        let mut st = lock(&self.0.state);
        st.limit = bytes.max(8 * BLOCK);
        st.trim();
    }
    pub fn set_ahead(&self, seconds: f64) { lock(&self.0.state).ahead = seconds; }

    pub fn stats(&self) -> Stats {
        let st = lock(&self.0.state);
        let mut block = st.want / BLOCK;
        while st.whole(block) && !st.size.is_some_and(|s| block * BLOCK >= s) { block += 1; }
        let end = st.blocks.get(&block).map_or(block * BLOCK, |b| block * BLOCK + b.len() as u64).min(st.size.unwrap_or(u64::MAX));
        Stats { held: st.blocks.len() as u64 * BLOCK, limit: st.limit, network: st.network,
            ahead: st.rate().map_or(0.0, |r| end.saturating_sub(st.want) as f64 / r) }
    }

    /// (connections made, jumps that kept theirs, whether it began from disk), for the log.
    pub fn history(&self) -> (u32, u32, bool) { let st = lock(&self.0.state); (st.connections, st.jumps_kept, st.from_disk) }
}

impl Drop for Film {
    /// Lets go of the connection at once, and keeps the film in the background.
    fn drop(&mut self) {
        let gone = {
            let mut st = lock(&self.0.state);
            st.users = st.users.saturating_sub(1);
            if st.users > 0 { return; }
            st.quit |= st.held_until.is_none_or(|until| Instant::now() > until);
            st.quit
        };
        self.0.moved.notify_all();
        let s = self.0.clone();
        std::thread::Builder::new().name("film-keep".into()).spawn(move || {
            s.keep();
            if gone { lock(&OPEN).retain(|(_, o)| !Arc::ptr_eq(o, &s)); }
        }).ok();
    }
}

/// Keeps every film that is open: the app is quitting, or may be ended in the background.
pub fn keep_all() {
    let open: Vec<_> = lock(&OPEN).iter().map(|(_, s)| s.clone()).collect();
    for s in open { s.keep(); }
}

/// Android is short of memory: stop growing. Cutting would throw away what the film is about to need.
#[cfg(target_os = "android")]
pub fn stop_growing() {
    for (_, s) in lock(&OPEN).iter() {
        let mut st = lock(&s.state);
        st.limit = st.limit.min(st.loose().max(32 << 20));
    }
}

/// How long the provider has refused the film `key`, which is being played, because its stream is taken.
pub fn busy(key: &str) -> Option<Duration> {
    let film = lock(&OPEN).iter().rev().find(|(k, _)| k == key).map(|(_, s)| s.clone())?;
    let since = lock(&film.state).busy?;
    Some(since.elapsed())
}

/// What is wrong with the connection of the film `key` (as the app keeps it), which is being played.
pub fn line_key(key: &str) -> Option<Line> {
    let film = lock(&OPEN).iter().rev().find(|(k, _)| crate::is_encoded(key, k)).map(|(_, s)| s.clone())?;
    let line = lock(&film.state).line();
    line
}

/// As [`busy`] for a media key as the app keeps it (`Playing::media_key`), before percent-encoding:
/// poll asks on every frame, so the encoded form is matched without making a String for each ask.
pub fn busy_key(key: &str) -> Option<Duration> {
    let film = lock(&OPEN).iter().rev().find(|(k, _)| crate::is_encoded(key, k)).map(|(_, s)| s.clone())?;
    let since = lock(&film.state).busy?;
    Some(since.elapsed())
}

/// The film `key` (as the app keeps it) is about to be read by someone else here: a TV it goes to, or the player it comes
/// back to. Its connection stays for them, as a new one would be refused for as long as the provider counts this one.
pub fn hand_over(key: &str) {
    for (_, s) in lock(&OPEN).iter().filter(|(k, _)| crate::is_encoded(key, k)) { lock(&s.state).held_until = Some(Instant::now() + HANDS); }
}
const HANDS: Duration = Duration::from_secs(20);

/// The film `key` for the TV it was handed to, while it is still open here.
pub fn handed(key: &str) -> Option<Film> {
    let film = lock(&OPEN).iter().rev().find(|(k, _)| crate::is_encoded(key, k)).map(|(_, s)| s.clone())?;
    {
        let mut st = lock(&film.state);
        if st.quit || st.refused || st.size.is_none() || st.held_until.take().is_none() { return None; }
        st.users += 1;
        st.dry = None;
    }
    Some(Film(film))
}

impl jasktv_core::FilmReader for Film {
    fn size(&self) -> Option<u64> { Film::size(self) }
    fn read(&self, at: u64, buf: &mut [u8]) -> Option<usize> {
        let until = Instant::now() + Duration::from_secs(25);
        loop {
            match Film::read(self, at, buf) {
                Ok(Got::Bytes(n)) => return Some(n),
                Ok(Got::Waiting) if Instant::now() < until => {}
                _ => return None,
            }
        }
    }
}

/// Whether the film (as in an address) is open here and changes hands.
pub fn between(key: &str) -> bool { lock(&OPEN).iter().any(|(k, s)| k == key && { let st = lock(&s.state); st.held_until.is_some() && !st.quit }) }

/// Whether playing `key` can begin from disk, without knowing where the file is yet.
pub fn kept(key: &str) -> bool { dir().is_some_and(|d| d.join(name(key)).is_file()) }

/// Why what a read waits for isn't coming. Taking it lets the next read try again.
fn trouble(st: &mut State) -> Option<Fail> { if st.refused { Some(Fail::Unsupported) } else { st.failed.take() } }

fn name(key: &str) -> String { format!("{:x}.film", Sha256::digest(key.as_bytes())) }

fn dir() -> Option<PathBuf> {
    if cfg!(test) { return std::env::var_os("JASKTV_RESUME_DIR").map(PathBuf::from); }
    #[cfg(target_os = "android")]
    let root = rune::android::cache_dir().or_else(rune::android::files_dir);
    #[cfg(any(windows, target_os = "macos", feature = "mpv"))]
    let root = std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("jaskTV"));
    #[cfg(not(any(windows, target_os = "android", target_os = "macos", feature = "mpv")))]
    let root: Option<PathBuf> = None;
    let dir = root?.join("resume");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The size, how many blocks are pinned, how many follow, their numbers and lengths, then their bytes in that order.
fn write(file: &Path, size: u64, pinned: &[(u64, Block)], run: &[(u64, Block)]) -> std::io::Result<()> {
    let part = file.with_extension(format!("part{:?}", std::thread::current().id()).replace(['(', ')'], ""));
    let done = (|| {
        let mut out = std::fs::File::create(&part)?;
        let mut head = MAGIC.to_vec();
        for n in [size, pinned.len() as u64, run.len() as u64] { head.extend(n.to_le_bytes()); }
        for (b, d) in pinned.iter().chain(run) { head.extend(b.to_le_bytes()); head.extend((d.len() as u64).to_le_bytes()); }
        out.write_all(&head)?;
        for (_, d) in pinned.iter().chain(run) { out.write_all(d)?; }
        drop(out);
        std::fs::rename(&part, file)
    })();
    if done.is_err() { let _ = std::fs::remove_file(&part); }
    done
}

/// Reads the pinned blocks at once; the rest is for `load_rest`, as (where in the file, block numbers).
fn load(file: &Path, st: &mut State) -> Option<(u64, Range<u64>)> {
    let mut f = std::fs::File::open(file).ok()?;
    let mut head = [0u8; 32];
    f.read_exact(&mut head).ok()?;
    let num = |i: usize| u64::from_le_bytes(head[i * 8..i * 8 + 8].try_into().unwrap());
    let (size, pins, run) = (num(1), num(2), num(3));
    if &head[..8] != MAGIC || size == 0 || run == 0 || pins + run > SAVED.0 / BLOCK { return None; }
    let mut table = vec![0u8; (pins + run) as usize * 16];
    f.read_exact(&mut table).ok()?;
    let word = |c: &[u8]| u64::from_le_bytes(c.try_into().unwrap());
    let blocks: Vec<(u64, u64)> = table.chunks(16).map(|c| (word(&c[..8]), word(&c[8..]))).collect();
    let len = |b: u64| size.saturating_sub(b.saturating_mul(BLOCK)).min(BLOCK);
    let (pinned, run) = blocks.split_at(pins as usize);
    // A file cut short (the app was ended while writing) is no use.
    let whole = 32 + table.len() as u64 + blocks.iter().map(|b| b.1.min(BLOCK)).sum::<u64>();
    if f.metadata().ok()?.len() != whole || run.windows(2).any(|w| w[1].0 != w[0].0 + 1) || run.iter().any(|b| b.1 != len(b.0)) { return None; }
    for &(b, n) in pinned {
        let mut d = vec![0u8; n.min(BLOCK) as usize];
        f.read_exact(&mut d).ok()?;
        st.pins.insert(b);
        st.blocks.insert(b, Arc::new(d));
    }
    let coming = run[0].0..run[run.len() - 1].0 + 1;
    st.size = Some(size);
    // The connection goes for what follows, not for the header it has.
    st.want = coming.start * BLOCK;
    st.jumped = st.want;
    st.coming = coming.clone();
    st.from_disk = true;
    Some((f.stream_position().ok()?, coming))
}

fn load_rest(s: &Shared, from: u64, blocks: Range<u64>) {
    let mut f = s.file.as_deref().and_then(|p| std::fs::File::open(p).ok());
    if let Some(f) = &mut f { let _ = f.seek(SeekFrom::Start(from)); }
    for b in blocks.clone() {
        let len = lock(&s.state).len_of(b);
        let mut d = vec![0u8; len];
        let read = f.as_mut().is_some_and(|f| f.read_exact(&mut d).is_ok());
        let mut st = lock(&s.state);
        if st.quit || st.coming != (b..blocks.end) { return; }
        if read { st.blocks.insert(b, Arc::new(d)); st.trim(); }
        st.coming = if read { b + 1..blocks.end } else { 0..0 };
        s.moved.notify_all();
        if !read { return; }
    }
}

/// Keeps the films played last.
fn prune(dir: &Path) {
    let mut files: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let old = Duration::from_secs(3600);
    for (i, (at, path)) in files.iter().enumerate() {
        let part = path.extension().is_some_and(|x| x != "film") && at.elapsed().is_ok_and(|t| t > old);
        if i >= SAVED.1 || part { let _ = std::fs::remove_file(path); }
    }
}

/// Reads the film for native/jp.c, through the hooks the disk cache has (which it then isn't).
#[cfg(windows)]
pub fn hooks(film: &Film) -> crate::disk_cache::CacheHooks {
    use std::ffi::{c_char, c_void};
    // SAFETY (all): the context is the Film given to `hooks`, which its owner keeps until after jp_close.
    extern "C" fn configure(_: *mut c_void, _: i64, _: *const u8, _: i32) -> i32 { 0 }
    extern "C" fn lookup(_: *mut c_void, _: i64, _: *mut u8, _: i32) -> i32 { 0 }
    extern "C" fn store(_: *mut c_void, _: i64, _: *const u8, _: i32, _: i64, _: i64) {}
    extern "C" fn has(_: *mut c_void, _: i64) -> i32 { 0 }
    extern "C" fn can_prefetch(_: *mut c_void, _: i64, _: i64, _: i64) -> i32 { 0 }
    extern "C" fn bytes(_: *mut c_void) -> i64 { 0 }
    extern "C" fn open(_: *mut c_void, _: *const c_char) -> i32 { 1 }
    extern "C" fn head(film: *mut c_void) -> i64 {
        let film = unsafe { &*film.cast::<Film>() };
        match film.head() { Ok(_) => film.size().map_or(0, |s| s as i64), Err(_) => -1 }
    }
    extern "C" fn read(film: *mut c_void, at: i64, buf: *mut u8, len: i32) -> i32 {
        let (film, buf) = unsafe { (&*film.cast::<Film>(), std::slice::from_raw_parts_mut(buf, len.max(0) as usize)) };
        match film.read(at.max(0) as u64, buf) { Ok(Got::Bytes(n)) => n as i32, Ok(Got::Waiting) => 0, Ok(Got::End) => -1, Err(_) => -2 }
    }
    crate::disk_cache::CacheHooks { context: (film as *const Film).cast_mut().cast(), configure, lookup, store, has, can_prefetch, bytes,
        remote_open: open, remote_head: head, remote_read: read }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::tests::serve;
    use std::sync::atomic::Ordering::SeqCst;

    const SIZE: u64 = 60 << 20;
    fn byte(at: u64) -> u8 { (at.wrapping_mul(37) ^ (at >> 13)) as u8 }
    fn provider(size: u64) -> crate::remote::tests::Provider {
        serve(size, Arc::new(|at, n| (at..at + n as u64).map(byte).collect()), true, Duration::from_secs(60), 60 << 20)
    }
    fn pull(f: &Film, at: u64, n: u64) {
        let (t, mut got, mut buf) = (Instant::now(), 0, vec![0u8; 50_000]);
        while got < n {
            assert!(t.elapsed() < Duration::from_secs(20), "stuck at {at}+{got}");
            if let Got::Bytes(k) = f.read(at + got, &mut buf).unwrap() {
                assert!(buf[..k].iter().enumerate().all(|(i, b)| *b == byte(at + got + i as u64)), "wrong bytes at {}", at + got);
                got += k as u64;
            }
        }
    }
    fn settle(f: &Film) -> Stats {
        let (mut last, t) = (f.stats(), Instant::now());
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let now = f.stats();
            if now.network == last.network && now.network > 0 || t.elapsed() > Duration::from_secs(20) { return now; }
            last = now;
        }
    }
    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("jasktv-film-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn it_fills_to_its_limit_a_third_behind() {
        let p = provider(SIZE);
        let f = Film::open_in(None, "a", &format!("http://127.0.0.1:{}/real", p.port), 12 << 20, Duration::ZERO);
        // The header and the index stay; then it plays from the middle.
        pull(&f, 0, 300_000);
        pull(&f, SIZE - 200_000, 200_000);
        pull(&f, 20 << 20, 1 << 20);
        f.mark(100.0, 101.0, 300.0);
        pull(&f, 21 << 20, 9 << 20);
        let s = settle(&f);
        let st = lock(&f.0.state);
        assert!(st.loose() <= 12 << 20 && s.held >= 11 << 20, "{s:?}");
        let (first, last) = (st.blocks.keys().find(|b| !st.pins.contains(b)).unwrap() * BLOCK >> 20, st.blocks.keys().rev().find(|b| !st.pins.contains(b)).unwrap() * BLOCK >> 20);
        assert!((25..=27).contains(&first) && (36..=38).contains(&last), "holds {first} to {last} MiB, reading at 30");
        assert!(st.pins.contains(&0) && st.pins.contains(&((SIZE - 1) / BLOCK)));
        drop(st);
        // Within it, and the pinned ends: nothing is asked for.
        let asked = p.asked.load(SeqCst);
        pull(&f, 0, 200_000);
        pull(&f, SIZE - 200_000, 200_000);
        assert_eq!((p.asked.load(SeqCst), p.refused.load(SeqCst)), (asked, 0));
        // A long run and a jump back out of it, on the one connection.
        pull(&f, 30 << 20, 15 << 20);
        pull(&f, 5 << 20, 2 << 20);
        assert_eq!((p.refused.load(SeqCst), f.history().0), (0, 1));
    }

    /// Its one stream is taken: the player can tell, and it is had as soon as the other is let go.
    #[test]
    fn a_taken_stream_is_waited_for() {
        // It goes on counting a closed one for two seconds.
        let p = serve(SIZE, Arc::new(|at, n| (at..at + n as u64).map(byte).collect()), true, Duration::from_secs(2), 60 << 20);
        let url = format!("http://127.0.0.1:{}/real", p.port);
        let first = Film::open_in(None, "k", &url, 24 << 20, Duration::ZERO);
        pull(&first, 0, 100_000);
        let key = "movie%7Ca%7Cwaits";
        let f = Film::open_in(None, key, &url, 24 << 20, Duration::ZERO);
        let t = Instant::now();
        while busy(key).is_none() { assert!(t.elapsed() < Duration::from_secs(5)); std::thread::sleep(Duration::from_millis(10)); }
        assert_eq!((f.read(0, &mut [0; 10]), busy("k")), (Ok(Got::Waiting), None));
        drop(first);
        pull(&f, 0, 100_000);
        assert_eq!(busy(key), None);
    }

    /// A provider that can be told to be out of order: 1 closes every connection, 2 sends a clip instead, 3 says there is none.
    fn moody(size: u64) -> (u16, Arc<std::sync::atomic::AtomicU32>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (port, mood) = (listener.local_addr().unwrap().port(), Arc::new(std::sync::atomic::AtomicU32::new(0)));
        let m = mood.clone();
        std::thread::spawn(move || for tcp in listener.incoming() {
            let (mut tcp, m) = (tcp.unwrap(), m.clone());
            std::thread::spawn(move || {
                let mut lines = BufReader::new(tcp.try_clone().unwrap());
                loop {
                    let (mut from, mut to, mut line) = (0u64, size - 1, String::new());
                    loop {
                        line.clear();
                        if lines.read_line(&mut line).unwrap_or(0) == 0 { return; }
                        if let Some((a, b)) = line.strip_prefix("Range: bytes=").and_then(|v| v.trim().split_once('-')) { from = a.parse().unwrap(); if let Ok(b) = b.parse::<u64>() { to = b.min(size - 1); } }
                        if line == "\r\n" { break; }
                    }
                    let whole = match m.load(SeqCst) {
                        1 => return,
                        2 => size / 8,
                        3 => { let _ = tcp.write_all(b"HTTP/1.1 404 Gone\r\nContent-Length: 0\r\n\r\n"); continue; }
                        _ => size,
                    };
                    let _ = tcp.write_all(format!("HTTP/1.1 206 Partial\r\nContent-Range: bytes {from}-{to}/{whole}\r\nContent-Length: {}\r\n\r\n", to - from + 1).as_bytes());
                    let mut at = from;
                    while at <= to {
                        if m.load(SeqCst) != 0 { return; }
                        let n = (to - at + 1).min(64 << 10);
                        if tcp.write_all(&(at..at + n).map(byte).collect::<Vec<_>>()).is_err() { return; }
                        at += n;
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            });
        });
        (port, mood)
    }

    /// 2026-12-31: a film handed back from a browser stopped with "the picture couldn't be decoded" while seconds of it were
    /// still in memory, because the provider's first answers weren't the film.
    #[test]
    fn a_film_plays_on_from_memory_while_its_connection_is_mended() {
        for wrong in [1, 2, 3] {
            let (port, mood) = moody(SIZE);
            let f = Film::open_in(None, "movie%7Ca%7Cmoody", &format!("http://127.0.0.1:{port}/real"), 6 << 20, Duration::ZERO);
            pull(&f, 0, 1 << 20);
            f.mark(1.0, 3.0, 400.0);
            settle(&f);
            assert_eq!(f.line(), None);
            mood.store(wrong, SeqCst);
            // What is in memory is read as if nothing had happened.
            let held = (f.stats().ahead * SIZE as f64 / 400.0) as u64 / BLOCK * BLOCK;
            assert!(held > 1 << 20, "{held}");
            pull(&f, 1 << 20, held - BLOCK);
            let t = Instant::now();
            while f.line().is_none() { assert!(t.elapsed() < Duration::from_secs(12), "mood {wrong}: said"); let _ = f.read((1 << 20) + held + (2 << 20), &mut [0; 10]); }
            let line = f.line().unwrap();
            assert!(!line.busy, "{line:?}");
            // And the rest as soon as it is there again.
            mood.store(0, SeqCst);
            pull(&f, (1 << 20) + held - BLOCK, 2 << 20);
            assert_eq!(f.line(), None, "mood {wrong}");
        }
    }

    /// One that is really gone is said to be, once nothing of it is left to play.
    #[test]
    fn a_film_that_is_gone_ends_when_nothing_is_left() {
        let (port, mood) = moody(SIZE);
        let f = Film::open_in(None, "movie%7Ca%7Cgone", &format!("http://127.0.0.1:{port}/real"), 4 << 20, Duration::ZERO);
        pull(&f, 0, 1 << 20);
        f.mark(1.0, 3.0, 400.0);
        settle(&f);
        mood.store(3, SeqCst);
        let (t, mut dry) = (Instant::now(), false);
        let why = loop {
            assert!(t.elapsed() < Duration::from_secs(12));
            match f.read(30 << 20, &mut [0; 10]) { Err(why) => break why, _ => dry |= f.line().is_some_and(|l| l.dry) }
        };
        assert!(dry && why == Fail::Status(404), "{why:?}");
    }

    /// Player to TV and back, at a provider that allows one connection and counts a closed one for a minute.
    #[test]
    fn a_film_changes_hands_on_the_connection_it_has() {
        let p = serve(SIZE, Arc::new(|at, n| (at..at + n as u64).map(byte).collect()), true, Duration::from_secs(60), 60 << 20);
        let url = format!("http://127.0.0.1:{}/real", p.port);
        let (coded, key) = ("movie%7Ca%7Chands", "movie|a|hands");
        let player = Film::open_in(None, coded, &url, 8 << 20, Duration::ZERO);
        pull(&player, 0, 1 << 20);
        assert!(handed(key).is_none(), "nobody handed it over");
        hand_over(key);
        drop(player);
        let tv = handed(key).expect("still open");
        let mut some = vec![0; 100_000];
        for at in [20u64 << 20, 25 << 20] {
            let mut n = 0;
            while n < some.len() { n += jasktv_core::FilmReader::read(&tv, at + n as u64, &mut some[n..]).unwrap(); }
            assert!(some.iter().enumerate().all(|(i, b)| *b == byte(at + i as u64)));
        }
        hand_over(key);
        drop(tv);
        assert!(between(coded));
        let player = Film::open_in(None, coded, &url, 8 << 20, Duration::ZERO);
        pull(&player, 26 << 20, 4 << 20);
        assert_eq!((player.history().0, p.refused.load(SeqCst)), (1, 0), "one connection all the while");
        assert!(!between(coded));
        // Stopped for good, it lets go at once.
        drop(player);
        let t = Instant::now();
        while lock(&OPEN).iter().any(|(k, _)| k == coded) { assert!(t.elapsed() < Duration::from_secs(3)); std::thread::sleep(Duration::from_millis(10)); }
    }

    #[test]
    fn it_loads_no_further_ahead_than_asked() {
        let p = provider(SIZE);
        let f = Film::open_in(None, "a", &format!("http://127.0.0.1:{}/real", p.port), 50 << 20, Duration::ZERO);
        f.set_ahead(60.0);
        pull(&f, 0, 100_000);
        f.mark(0.0, 1.0, 600.0); // 60 s is a tenth of it
        let s = settle(&f);
        // What it had asked for before it knew the film's length may be more, but then it stops.
        assert!(s.held < 20 << 20 && s.ahead >= 55.0, "{s:?}");
    }

    #[test]
    fn a_kept_film_starts_without_the_provider() {
        let d = temp("kept");
        let p = provider(SIZE);
        let url = format!("http://127.0.0.1:{}/real", p.port);
        let f = Film::open_in(Some(d.clone()), "k", &url, 24 << 20, Duration::ZERO);
        pull(&f, 0, 300_000);
        // The index is read at the first skip, once it plays.
        f.mark(0.0, 1.0, 600.0);
        pull(&f, SIZE - 100_000, 100_000);
        pull(&f, 10 << 20, 1 << 20);
        // Ten seconds a MiB: at 200 s, 20 MiB in.
        for i in 11..25u64 { f.mark(100.0, i as f64 * 10.0, 600.0); pull(&f, i << 20, 1 << 20); }
        f.mark(200.0, 250.0, 600.0);
        settle(&f);
        f.0.keep();
        let file = d.join(name("k"));
        assert!(file.is_file());
        drop(f);
        // No provider at all: the header, the index and the film from before 200 s are there.
        let f = Film::open_in(Some(d.clone()), "k", "http://127.0.0.1:1/none", 24 << 20, Duration::from_secs(60));
        assert_eq!(f.size(), Some(SIZE));
        pull(&f, 0, 300_000);
        pull(&f, SIZE - 100_000, 100_000);
        pull(&f, 19 << 20, 6 << 20);
        assert_eq!((f.stats().network, f.history().2), (0, true));
        drop(f);
        // With it again, it carries straight on past what was kept.
        let p = provider(SIZE);
        let f = Film::open_in(Some(d.clone()), "k", &format!("http://127.0.0.1:{}/real", p.port), 24 << 20, Duration::ZERO);
        pull(&f, 19 << 20, 30 << 20);
        drop(f);
        // Another file under the same key: the player is told once, then reads the new one.
        let p = provider(SIZE - 5);
        std::thread::sleep(Duration::from_millis(300));
        assert!(file.is_file());
        let f = Film::open_in(Some(d.clone()), "k", &format!("http://127.0.0.1:{}/real", p.port), 24 << 20, Duration::ZERO);
        let t = Instant::now();
        while f.size() == Some(SIZE) { assert!(t.elapsed() < Duration::from_secs(5)); std::thread::sleep(Duration::from_millis(10)); }
        assert_eq!(f.read(0, &mut [0; 10]), Err(Fail::Network));
        pull(&f, 0, 1 << 20);
        drop(f);
        std::thread::sleep(Duration::from_millis(300));
        // A film that is over isn't kept, and a broken file isn't read.
        std::fs::write(&file, b"JTVFILM1 cut short").unwrap();
        let f = Film::open_in(Some(d.clone()), "k", &url, 24 << 20, Duration::ZERO);
        assert_eq!(f.size(), None);
        f.mark(590.0, 600.0, 600.0);
        f.0.keep();
        assert!(!file.exists());
        drop(f);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn lowering_the_limit_drops_read_ahead_blocks_at_once() {
        let p = provider(SIZE);
        let f = Film::open_in(None, "a", &format!("http://127.0.0.1:{}/real", p.port), 32 << 20, Duration::ZERO);
        pull(&f, 0, 300_000);
        pull(&f, SIZE - 200_000, 200_000);
        pull(&f, 20 << 20, 1 << 20);
        f.mark(100.0, 101.0, 300.0);
        pull(&f, 21 << 20, 1 << 20);
        let before = settle(&f);
        assert!(before.held >= 28 << 20, "the film filled its budget: {before:?}");
        f.set_limit(8 << 20);
        let after = f.stats();
        assert!(after.held < before.held, "held fell from {} to {}", before.held, after.held);
        let st = lock(&f.0.state);
        assert!(st.loose() <= 8 << 20, "loose {} is still over the new limit", st.loose());
        assert!(st.pins.iter().all(|b| st.blocks.contains_key(b)), "pinned blocks stay");
        drop(st);
        drop(f);
    }
}
