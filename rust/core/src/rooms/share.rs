//! Sending the host's own stream to the room. Off unless the host turns it on, and then good only for the one item
//! that is playing: a ticket names the room, the item, its playback generation and the one path it may fetch, and is
//! thrown away when sharing goes off, the item changes or the room ends. The upload figure is measured from what has
//! really gone over the line; before anything has, it carries nobody and no more guests are let in than it can carry.
//!
//! A live channel is pulled from the provider once and split among the guests watching it, so a second guest never
//! opens a second connection to the provider.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// What one guest's copy of a film is assumed to need: enough for 1080p.
pub(crate) const WANT_BPS: u64 = 4_000_000;
/// A stretch shorter than this says nothing of the line.
pub(crate) const LEAST: Duration = Duration::from_millis(250);
/// A transfer smaller than this is no measurement of a line either.
pub(crate) const FEW: u64 = 256 << 10;
/// How long a measured figure is believed.
const FRESH: Duration = Duration::from_secs(300);
/// The most a single room may carry.
const MOST_GUESTS: u8 = 7;
/// How many streams one guest may hold side by side (a player asks for ranges beside its playing one).
const PER_GUEST: u8 = 4;
/// How much of a live channel waits for a guest that reads slowly before it is dropped for that guest.
const QUEUE: usize = 64;
/// How many read chunks a guest joining a live pull is given from before it joined, so it starts on the same stream.
const HISTORY: usize = QUEUE / 2;
/// How long one upstream read may stay silent before its connection is closed.
const READ_LIMIT: Duration = if cfg!(test) { Duration::from_millis(350) } else { Duration::from_secs(30) };
/// How long a new guest waits for a closing upstream to let go of its channel before giving up.
const WAIT_CLOSE: Duration = if cfg!(test) { Duration::from_secs(5) } else { Duration::from_secs(10) };

/// The host's upload pace: away.rs's sustained Figure, fed only by transfers big enough to measure.
#[derive(Default)]
pub(crate) struct Pace {
    figure: crate::away::Figure,
}

impl Pace {
    /// Records `bytes` sent in `took`. A short or small send is ignored; the Figure keeps the best sustained rate.
    pub fn observe(&mut self, bytes: u64, took: Duration, now: Instant) {
        if bytes < FEW || took < LEAST {
            return;
        }
        self.figure.add(now, bytes, took);
    }

    /// The measured line now, or 0 when nothing has been measured yet.
    pub fn bps(&self, now: Instant) -> u64 {
        self.figure.fresh_bps(now).unwrap_or(0)
    }

    /// How many guests at [WANT_BPS] the measured line carries now. Unmeasured carries nobody.
    pub fn carries(&self, now: Instant) -> u8 {
        let bps = self.bps(now);
        if bps < WANT_BPS {
            0
        } else {
            (bps / WANT_BPS).min(u64::from(MOST_GUESTS)) as u8
        }
    }

    /// Short plain words for the host before turning sharing on: the measured line and what it carries.
    pub fn words(&self, now: Instant) -> String {
        let bps = self.bps(now);
        let mbit = bps / 1_000_000;
        match self.carries(now) {
            0 if bps == 0 => "The upload has not been measured yet; no guest can be sent a stream until it is.".into(),
            0 => format!("About {mbit} Mbit/s: too slow for one guest's stream at {} Mbit/s.", WANT_BPS / 1_000_000),
            1 => format!("About {mbit} Mbit/s: one guest at {} Mbit/s; two may stutter.", WANT_BPS / 1_000_000),
            n => format!("About {mbit} Mbit/s: {n} guests at {} Mbit/s.", WANT_BPS / 1_000_000),
        }
    }

    /// Whether one more guest fits beside the `active` already watching.
    pub fn admits(&self, active: u8, now: Instant) -> bool {
        active < self.carries(now)
    }
}

/// Why a ticket or a guest was turned away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    Off,
    Ended,
    OtherItem,
    OtherPath,
    UnknownTicket,
    Full,
    Busy,
}

impl Refused {
    /// Short plain words for the guest, never a key, path or name.
    pub fn words(self) -> &'static str {
        match self {
            Refused::Off => "The host isn't sending their stream.",
            Refused::Ended => "The room has ended.",
            Refused::OtherItem => "That stream is for something else.",
            Refused::OtherPath => "That stream isn't part of this ticket.",
            Refused::UnknownTicket => "That stream isn't open.",
            Refused::Full => "The host's upload is already carrying as many guests as it can.",
            Refused::Busy => "This guest already has as many streams open as it may.",
        }
    }
}

/// What the host may read for a guest. A file is read by the host here; a live channel is pulled once and shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    File(PathBuf),
    Live(String),
}

/// A running guest stream's stop flag, raised when sharing ends, the item changes, the guest leaves or the room ends.
#[derive(Clone)]
pub(crate) struct Stop(Arc<StopInner>);

struct StopInner {
    on: AtomicBool,
    wake: tokio::sync::Notify,
}

impl Stop {
    pub fn new() -> Self { Stop(Arc::new(StopInner { on: AtomicBool::new(false), wake: tokio::sync::Notify::new() })) }
    pub fn cancel(&self) { self.0.on.store(true, Ordering::Release); self.0.wake.notify_one(); }
    pub fn stopped(&self) -> bool { self.0.on.load(Ordering::Acquire) }
    /// Resolves once cancelled, without losing a cancellation that lands before the wait begins.
    pub async fn stopped_async(&self) {
        loop {
            let notified = self.0.wake.notified();
            if self.stopped() { return; }
            notified.await;
        }
    }
}

/// What a file range asks and what a player gets: whole, a part, or beyond the end.
pub(crate) enum FileRange {
    Whole { len: u64, reader: Box<dyn Read + Send> },
    Part { len: u64, from: u64, to: u64, reader: Box<dyn Read + Send> },
    Outside { len: u64 },
}

struct Held<R> {
    inner: R,
    _reading: crate::recordings_routes::Reading,
}

impl<R: Read> Read for Held<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

/// Opens `path` at `range` (`from` and optional inclusive `to`), the only file reader guest streams use.
pub(crate) fn open_file(path: &Path, range: Option<(u64, Option<u64>)>) -> io::Result<FileRange> {
    let (mut file, reading) = crate::recordings_routes::open_reader(path)?;
    let len = file.metadata()?.len();
    let Some((from, to)) = range else {
        return Ok(FileRange::Whole { len, reader: Box::new(Held { inner: file, _reading: reading }) });
    };
    if from >= len { return Ok(FileRange::Outside { len }); }
    let to = to.map_or(len - 1, |t| t.min(len - 1)).max(from);
    file.seek(SeekFrom::Start(from))?;
    Ok(FileRange::Part { len, from, to, reader: Box::new(Held { inner: file.take(to - from + 1), _reading: reading }) })
}

/// Content type by file extension, as core serves own files.
pub(crate) fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "mkv" => "video/x-matroska",
        "ts" => "video/mp2t",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        _ => "video/mp4",
    }
}

/// A ticket good for one room, one item, one playback generation and one path, and only while sharing is on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Ticket {
    token: String,
    room: String,
    item: String,
    path: String,
    generation: u64,
}

/// The host's sharing switch and the tickets it has given out.
pub(crate) struct Share {
    room: String,
    on: bool,
    item: Option<String>,
    generation: u64,
    tickets: Vec<Ticket>,
    /// Guests with a stream open now, and how many streams each holds.
    active: HashMap<String, u8>,
    /// Guests already let in during this sharing switch; a retry after a break keeps their place.
    known: HashSet<String>,
    pace: Pace,
    source: Option<Source>,
    streams: HashMap<u64, (String, Stop)>,
    next_stream: u64,
}

impl Share {
    pub fn new(room: &str) -> Self {
        Share {
            room: room.into(), on: false, item: None, generation: 0, tickets: Vec::new(), active: HashMap::new(),
            known: HashSet::new(), pace: Pace::default(), source: None, streams: HashMap::new(), next_stream: 1,
        }
    }

    pub fn on(&self) -> bool {
        self.on
    }

    pub fn item(&self) -> Option<&str> {
        self.item.as_deref()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn pace(&self) -> &Pace {
        &self.pace
    }

    /// Records a measured transfer on the host's line.
    pub fn sent(&mut self, bytes: u64, took: Duration, now: Instant) {
        self.pace.observe(bytes, took, now);
    }

    /// Turns sharing on for `item` at `generation`, minting a fresh ticket for the one path a film is read by. Turning
    /// it on again for the same item keeps nothing of the old switch: the old ticket dies and a new one is made.
    pub fn enable(&mut self, item: &str, path: &str, generation: u64) -> String {
        self.enable_for(item, path, generation, Source::File(PathBuf::new()))
    }

    /// Turns sharing on for `item` at `generation`, with what the host may read for guests.
    pub fn enable_for(&mut self, item: &str, path: &str, generation: u64, source: Source) -> String {
        self.cancel_streams();
        self.tickets.clear();
        self.active.clear();
        self.known.clear();
        self.on = true;
        self.item = Some(item.to_string());
        self.generation = generation;
        self.source = Some(source);
        let token = jasktv_engine::random_hex(24);
        self.tickets.push(Ticket { token: token.clone(), room: self.room.clone(), item: item.to_string(), path: path.to_string(), generation });
        token
    }

    pub fn source(&self) -> Option<&Source> { self.source.as_ref() }

    fn cancel_streams(&mut self) {
        for (_, (_, stop)) in self.streams.drain() { stop.cancel(); }
    }

    /// Turns sharing off; every ticket and every active guest ceases with the switch.
    pub fn disable(&mut self) {
        self.on = false;
        self.item = None;
        self.source = None;
        self.tickets.clear();
        self.active.clear();
        self.known.clear();
        self.cancel_streams();
    }

    /// The item playing changed: sharing is off again and nothing that was granted survives, even when a new copy of
    /// the same item moved the playback generation.
    pub fn item_changed(&mut self, item: Option<&str>, generation: u64) {
        if self.item.as_deref() != item || self.generation != generation {
            self.disable();
            self.generation = generation;
        }
    }

    /// The room ended: nothing of the share is kept.
    pub fn ended(&mut self) {
        self.disable();
    }

    /// The ticket the host shows for sharing now, if any.
    pub fn ticket(&self) -> Option<&str> {
        self.tickets.first().map(|t| t.token.as_str())
    }

    /// Whether `token` may be used for this room, this item, this playback generation and this path right now. Does not
    /// count a guest yet.
    pub fn check(&self, token: &str, item: &str, path: &str) -> Result<(), Refused> {
        self.check_generation(token, item, path, self.generation)
    }

    /// As [`Self::check`], and the playback generation in the ask must be the ticket's own.
    pub fn check_generation(&self, token: &str, item: &str, path: &str, generation: u64) -> Result<(), Refused> {
        if !self.on {
            return Err(Refused::Off);
        }
        let Some(t) = self.tickets.iter().find(|t| t.token == token) else { return Err(Refused::UnknownTicket) };
        if t.room != self.room {
            return Err(Refused::Ended);
        }
        if t.item != item || self.item.as_deref() != Some(item) || t.generation != self.generation || generation != t.generation {
            return Err(Refused::OtherItem);
        }
        if t.path != path {
            return Err(Refused::OtherPath);
        }
        Ok(())
    }

    /// Lets `guest` open a stream under `token`, if the ticket fits what is asked and the measured line still carries
    /// one more. A guest already watching may open another range without taking a second share.
    pub fn open(&mut self, guest: &str, token: &str, item: &str, path: &str, now: Instant) -> Result<(), Refused> {
        self.check(token, item, path)?;
        self.take_place(guest, now)
    }

    /// Starts a stream for `guest` under `token`, checking the item, path and playback generation and counting a stop handle.
    pub fn begin(&mut self, guest: &str, token: &str, item: &str, path: &str, generation: u64, now: Instant) -> Result<(u64, Stop), Refused> {
        self.check_generation(token, item, path, generation)?;
        self.take_place(guest, now)?;
        let id = self.next_stream;
        self.next_stream = self.next_stream.wrapping_add(1).max(1);
        let stop = Stop::new();
        self.streams.insert(id, (guest.to_string(), stop.clone()));
        Ok((id, stop))
    }

    fn take_place(&mut self, guest: &str, now: Instant) -> Result<(), Refused> {
        let held = self.active.get(guest).copied().unwrap_or(0);
        let count = self.active.len() as u8;
        if held >= PER_GUEST {
            return Err(Refused::Busy);
        }
        if held == 0 && !self.known.contains(guest) && !self.pace.admits(count, now) {
            return Err(Refused::Full);
        }
        self.active.insert(guest.to_string(), held.saturating_add(1));
        self.known.insert(guest.to_string());
        Ok(())
    }

    /// Finishes one tracked stream, counting the guest's place and stopping it if still running.
    pub fn finish(&mut self, guest: &str, id: u64) {
        let mine = self.streams.get(&id).is_some_and(|(who, _)| who == guest);
        if !mine { return; }
        if let Some((_, stop)) = self.streams.remove(&id) {
            self.close(guest);
            stop.cancel();
        }
    }

    /// One stream of `guest` closed. Once their last goes they no longer count against the upload.
    pub fn close(&mut self, guest: &str) {
        if let Some(n) = self.active.get_mut(guest) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.active.remove(guest);
            }
        }
    }

    /// A guest left or dropped: no stream of theirs is kept and they are a new guest again.
    pub fn left(&mut self, guest: &str) {
        self.active.remove(guest);
        self.known.remove(guest);
        let gone: Vec<u64> = self.streams.iter().filter(|(_, (g, _))| g == guest).map(|(id, _)| *id).collect();
        for id in gone {
            if let Some((_, stop)) = self.streams.remove(&id) { stop.cancel(); }
        }
    }

    /// Guests holding a stream now.
    pub fn watching(&self) -> u8 {
        self.active.len() as u8
    }

    /// The ticket a guest is shown: never the room key, only the one token while sharing is on.
    pub fn view(&self, now: Instant) -> serde_json::Value {
        serde_json::json!({
            "on": self.on,
            "uploadBps": self.pace.bps(now),
            "carries": self.pace.carries(now),
            "watching": self.watching(),
            "words": self.pace.words(now),
            "ticket": self.ticket(),
            "item": self.item.clone(),
        })
    }
}

/// Stops an upstream from another thread: closing its connection unblocks a read waiting on it.
#[derive(Clone)]
pub(crate) struct Cancel(Arc<dyn Fn() + Send + Sync>);

impl Cancel {
    pub fn new(close: impl Fn() + Send + Sync + 'static) -> Self {
        Cancel(Arc::new(close))
    }

    pub fn cancel(&self) {
        (self.0)();
    }
}

/// An upstream connection and the handle that closes it from another thread.
pub(crate) struct Upstream {
    pub reader: Box<dyn Read + Send>,
    pub cancel: Cancel,
}

impl Upstream {
    pub fn new(reader: impl Read + Send + 'static, cancel: Cancel) -> Self {
        Upstream { reader: Box::new(reader), cancel }
    }
}

type Chunk = Arc<[u8]>;
pub(crate) type Outcome = io::Result<Chunk>;

/// The shared registry of live pulls, one per channel.
struct TapsInner {
    state: Mutex<TapsState>,
    changed: Condvar,
    read_limit: Duration,
}

#[derive(Default)]
struct TapsState {
    open: HashMap<String, Arc<Pass>>,
}

/// One live channel being pulled from the provider once for all the guests watching it.
struct Pass {
    channel: String,
    read_limit: Duration,
    /// The guests and the short backlog are guarded together, so a new guest gets the backlog and then every chunk
    /// after it without a gap.
    inner: Mutex<PassInner>,
    /// Set when the last guest leaves or the pull is cancelled; the reader is interrupted, and the reservation stays
    /// until its read has returned and its connection is closed.
    stopping: AtomicBool,
    /// Set by the read watchdog just before it interrupts a silent upstream.
    deadline_hit: AtomicBool,
    /// The handle that closes the upstream connection from another thread.
    cancel: Mutex<Option<Cancel>>,
    /// When the current read began, and whether the pump has finished; the watchdog waits on `wake`.
    watching: Mutex<Watching>,
    wake: Condvar,
}

struct PassInner {
    /// Kept so that a second guest joins this pull instead of opening another upstream connection.
    guests: HashMap<String, SyncSender<Outcome>>,
    /// The last chunks read, replayed to a guest that joins just after the pull started.
    history: Vec<Chunk>,
    opening: bool,
    finished: bool,
}

struct Watching {
    reading_since: Option<Instant>,
    done: bool,
}

impl Pass {
    fn new(channel: &str, read_limit: Duration) -> Self {
        Pass {
            channel: channel.to_string(),
            read_limit,
            inner: Mutex::new(PassInner { guests: HashMap::new(), history: Vec::new(), opening: true, finished: false }),
            stopping: AtomicBool::new(false),
            deadline_hit: AtomicBool::new(false),
            cancel: Mutex::new(None),
            watching: Mutex::new(Watching { reading_since: None, done: false }),
            wake: Condvar::new(),
        }
    }

    fn interrupt(&self) {
        let cancel = self.cancel.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(c) = cancel {
            c.cancel();
        }
    }

    fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        self.interrupt();
    }
}

/// Live pulls keyed by channel. Each channel has at most one upstream reader, and its reservation is kept until that
/// reader has actually closed, so a replacement never opens a second provider connection beside the old one.
#[derive(Clone)]
pub(crate) struct Taps {
    inner: Arc<TapsInner>,
}

impl Default for Taps {
    fn default() -> Self {
        Taps { inner: Arc::new(TapsInner { state: Mutex::new(TapsState::default()), changed: Condvar::new(), read_limit: READ_LIMIT }) }
    }
}

impl Taps {
    pub fn new() -> Self {
        Taps::default()
    }

    /// A registry with its own silent-read deadline, so tests can keep sharing clear of the short test watchdog.
    #[cfg(test)]
    fn with_read_limit(read_limit: Duration) -> Self {
        Taps { inner: Arc::new(TapsInner { state: Mutex::new(TapsState::default()), changed: Condvar::new(), read_limit }) }
    }

    /// Subscribes `guest` to `channel`. `gate` acquires the provider gate and `source` opens the connection under it;
    /// both are called only when no live pull for `channel` is open. Two guests of one channel therefore make one
    /// connection, and a later guest one more after the old reader has closed. Each guest receives the chunks through
    /// its own bounded queue, so a slow guest is dropped for itself without stalling the pull or the others.
    pub fn watch(
        &self,
        guest: &str,
        channel: &str,
        gate: impl FnOnce() -> io::Result<Box<dyn Send>>,
        source: impl FnOnce() -> io::Result<Upstream>,
    ) -> io::Result<Receiver<Outcome>> {
        let deadline = Instant::now() + WAIT_CLOSE;
        let reserved = loop {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pass) = state.open.get(channel).cloned() {
                let mut inner = pass.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.finished || inner.opening || pass.stopping.load(Ordering::Acquire) {
                    drop(inner);
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "the old stream is still closing"));
                    }
                    let _ = self.inner.changed.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                let (tx, rx) = mpsc::sync_channel(QUEUE);
                for chunk in &inner.history {
                    let _ = tx.try_send(Ok(chunk.clone()));
                }
                inner.guests.insert(guest.to_string(), tx);
                return Ok(rx);
            }
            let pass = Arc::new(Pass::new(channel, self.inner.read_limit));
            state.open.insert(channel.to_string(), pass.clone());
            break pass;
        };
        let opened = open_pull(&reserved, guest, gate, source);
        let (up, lease, rx) = match opened {
            Ok(v) => v,
            Err(e) => {
                close_pass(&reserved, Some(&e));
                release(&self.inner, &reserved);
                return Err(e);
            }
        };
        let watch_pass = reserved.clone();
        let watch_cancel = up.cancel.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("room-live-watch".into())
            .spawn(move || watch_reads(watch_pass, watch_cancel))
        {
            drop(up);
            drop(lease);
            close_pass(&reserved, Some(&e));
            release(&self.inner, &reserved);
            return Err(e);
        }
        let pull = Pull { reader: up.reader, cancel: up.cancel, lease };
        let pump_pass = reserved.clone();
        let pump_taps = self.inner.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("room-live".into())
            .spawn(move || pump(pull, pump_pass, pump_taps))
        {
            close_pass(&reserved, Some(&e));
            release(&self.inner, &reserved);
            return Err(e);
        }
        {
            let _state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            reserved.inner.lock().unwrap_or_else(|e| e.into_inner()).opening = false;
        }
        self.inner.changed.notify_all();
        Ok(rx)
    }

    /// `guest` stops watching `channel`. When the last guest goes the pull is interrupted; its reservation stays until
    /// the reader has closed, so a later guest opens a new one only after the old provider connection is gone.
    pub fn leave(&self, guest: &str, channel: &str) {
        let pass = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).open.get(channel).cloned();
        let Some(pass) = pass else { return };
        let stop = {
            let mut inner = pass.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.opening || inner.finished {
                false
            } else {
                inner.guests.remove(guest);
                if inner.guests.is_empty() {
                    pass.stopping.store(true, Ordering::Release);
                    true
                } else {
                    false
                }
            }
        };
        if stop {
            pass.interrupt();
        }
    }

    /// Stops every pull now, keeping each channel's reservation until its reader has closed.
    pub fn cancel_all(&self) {
        let passes: Vec<Arc<Pass>> = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).open.values().cloned().collect();
        for pass in passes {
            pass.stop();
        }
    }

    /// Whether one pull for `channel` is reserved now, including one whose reader is still closing.
    pub fn pulling(&self, channel: &str) -> bool {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).open.contains_key(channel)
    }
}

/// Acquires the provider gate and opens one upstream under it, refusing if the reservation was stopped meanwhile.
fn open_pull(
    reserved: &Arc<Pass>,
    guest: &str,
    gate: impl FnOnce() -> io::Result<Box<dyn Send>>,
    source: impl FnOnce() -> io::Result<Upstream>,
) -> io::Result<(Upstream, Box<dyn Send>, Receiver<Outcome>)> {
    let stopped = || io::Error::new(io::ErrorKind::Interrupted, "the stream was stopped");
    if reserved.stopping.load(Ordering::Acquire) {
        return Err(stopped());
    }
    let lease = gate()?;
    if reserved.stopping.load(Ordering::Acquire) {
        return Err(stopped());
    }
    let up = source()?;
    if reserved.stopping.load(Ordering::Acquire) {
        drop(up);
        drop(lease);
        return Err(stopped());
    }
    *reserved.cancel.lock().unwrap_or_else(|e| e.into_inner()) = Some(up.cancel.clone());
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    reserved.inner.lock().unwrap_or_else(|e| e.into_inner()).guests.insert(guest.to_string(), tx);
    Ok((up, lease, rx))
}

struct Pull {
    /// Declared before `lease` so closing the connection precedes giving the provider gate back.
    reader: Box<dyn Read + Send>,
    cancel: Cancel,
    lease: Box<dyn Send>,
}

/// Watches one upstream read: a read silent for its read limit is interrupted, which unblocks it.
fn watch_reads(pass: Arc<Pass>, cancel: Cancel) {
    let mut w = pass.watching.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if w.done {
            return;
        }
        match w.reading_since {
            Some(at) => {
                let left = pass.read_limit.saturating_sub(at.elapsed());
                if left.is_zero() {
                    pass.deadline_hit.store(true, Ordering::Release);
                    drop(w);
                    cancel.cancel();
                    return;
                }
                let (guard, _) = pass.wake.wait_timeout(w, left).unwrap_or_else(|e| e.into_inner());
                w = guard;
            }
            None => {
                w = pass.wake.wait(w).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

/// Marks the pass finished, closes its guest channels with a clean end or the terminal error, and ends the watchdog.
fn close_pass(pass: &Arc<Pass>, err: Option<&io::Error>) {
    let guests = {
        let mut inner = pass.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.finished = true;
        inner.opening = false;
        inner.history.clear();
        std::mem::take(&mut inner.guests)
    };
    {
        let mut w = pass.watching.lock().unwrap_or_else(|e| e.into_inner());
        w.done = true;
        w.reading_since = None;
        pass.wake.notify_all();
    }
    for (_, tx) in guests {
        let _ = match err {
            None => tx.try_send(Ok(Arc::from(&[][..]))),
            Some(e) => tx.try_send(Err(io::Error::new(e.kind(), e.to_string()))),
        };
    }
}

/// Removes this exact pass from the registry and wakes anyone waiting to reuse its channel.
fn release(taps: &Arc<TapsInner>, pass: &Arc<Pass>) {
    {
        let mut state = taps.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.open.get(&pass.channel).is_some_and(|p| Arc::ptr_eq(p, pass)) {
            state.open.remove(&pass.channel);
        }
    }
    taps.changed.notify_all();
}

/// Reads the one upstream in chunks and hands each to every guest still subscribed; a guest whose queue is full is
/// dropped rather than held, so the pull keeps pace with the provider. Every exit closes the guests with the reason,
/// closes the upstream before giving the provider gate back, and only then frees the channel for a replacement.
fn pump(mut pull: Pull, pass: Arc<Pass>, taps: Arc<TapsInner>) {
    let mut buf = vec![0u8; 64 << 10];
    let err: Result<(), io::Error> = loop {
        if pass.stopping.load(Ordering::Acquire) {
            break Err(io::Error::new(io::ErrorKind::Interrupted, "the stream was stopped"));
        }
        {
            let mut w = pass.watching.lock().unwrap_or_else(|e| e.into_inner());
            w.reading_since = Some(Instant::now());
            pass.wake.notify_all();
        }
        let got = pull.reader.read(&mut buf);
        {
            let mut w = pass.watching.lock().unwrap_or_else(|e| e.into_inner());
            w.reading_since = None;
            pass.wake.notify_all();
        }
        if pass.stopping.load(Ordering::Acquire) {
            break Err(io::Error::new(io::ErrorKind::Interrupted, "the stream was stopped"));
        }
        if pass.deadline_hit.load(Ordering::Acquire) {
            break Err(io::Error::new(io::ErrorKind::TimedOut, "the upstream stopped sending"));
        }
        match got {
            Ok(0) => break Ok(()),
            Ok(n) => {
                let chunk: Chunk = Arc::from(&buf[..n]);
                let mut inner = pass.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.finished {
                    break Err(io::Error::new(io::ErrorKind::Interrupted, "the stream was stopped"));
                }
                if inner.history.len() >= HISTORY {
                    inner.history.remove(0);
                }
                inner.history.push(chunk.clone());
                inner.guests.retain(|_, tx| tx.try_send(Ok(chunk.clone())).is_ok());
                if inner.guests.is_empty() {
                    break Err(io::Error::new(io::ErrorKind::Interrupted, "no guests are watching"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => break Err(e),
        }
    };
    close_pass(&pass, err.as_ref().err());
    drop(pull.reader);
    drop(pull.cancel);
    drop(pull.lease);
    release(&taps, &pass);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;

    fn now() -> Instant {
        Instant::now()
    }

    fn open_gate() -> io::Result<Box<dyn Send>> {
        Ok(Box::new(()))
    }

    /// Off by default: nothing can be fetched with any ticket until the host turns sharing on, and a ticket minted
    /// for one item and one path is refused for another path, another item, another room and after the switch ends.
    #[test]
    fn a_ticket_is_good_only_for_its_room_item_path_and_only_while_on() {
        let mut sh = Share::new("r1");
        assert!(!sh.on() && sh.ticket().is_none(), "off by default");
        assert_eq!(sh.check("anything", "movie|u|1", "video"), Err(Refused::Off));
        let token = sh.enable("movie|u|1", "video", 1);
        assert!(sh.on());
        assert_eq!(sh.check(&token, "movie|u|1", "video"), Ok(()));
        assert_eq!(sh.check(&token, "movie|u|1", "live.m3u8"), Err(Refused::OtherPath), "another path with the ticket is refused");
        assert_eq!(sh.check(&token, "movie|u|2", "video"), Err(Refused::OtherItem), "another item with the ticket is refused");
        assert_eq!(sh.check("wrong", "movie|u|1", "video"), Err(Refused::UnknownTicket));
        sh.disable();
        assert_eq!(sh.check(&token, "movie|u|1", "video"), Err(Refused::Off), "the switch ends it");
        assert!(sh.ticket().is_none());
    }

    /// The room ending, the item changing or the host switching sharing on again ends the old ticket, and the room's
    /// own ticket is never accepted in another room.
    #[test]
    fn a_ticket_is_refused_after_the_room_ends_or_the_item_changes() {
        let mut sh = Share::new("r1");
        let token = sh.enable("movie|u|1", "video", 1);
        sh.item_changed(Some("movie|u|2"), 2);
        assert!(!sh.on());
        assert_eq!(sh.check(&token, "movie|u|2", "video"), Err(Refused::Off), "an item change ends sharing");
        let token = sh.enable("movie|u|2", "video", 2);
        sh.item_changed(Some("movie|u|2"), 2);
        assert!(sh.on(), "the same item and generation keeps sharing on");
        assert_eq!(sh.check(&token, "movie|u|2", "video"), Ok(()));
        sh.item_changed(Some("movie|u|2"), 3);
        assert!(!sh.on(), "a new playback generation ends sharing even for the same item");
        assert_eq!(sh.check(&token, "movie|u|2", "video"), Err(Refused::Off), "its ticket is refused");
        let token = sh.enable("movie|u|2", "video", 3);
        let other = sh.enable("movie|u|2", "video", 3);
        assert_ne!(token, other);
        assert_eq!(sh.check(&token, "movie|u|2", "video"), Err(Refused::UnknownTicket), "a new switch makes a new ticket");
        sh.ended();
        assert!(!sh.on());
        assert_eq!(sh.check(&other, "movie|u|2", "video"), Err(Refused::Off), "after the end it is refused");
        let mut elsewhere = Share::new("r2");
        let t = elsewhere.enable("movie|u|2", "video", 3);
        assert_eq!(sh.check(&t, "movie|u|2", "video"), Err(Refused::Off));
    }

    /// The measured line says how many guests fit, never before there is a measurement; more are refused, and a
    /// slow or zero line claims nobody.
    #[test]
    fn the_measured_line_says_how_many_fit_and_refuses_more() {
        let mut sh = Share::new("r1");
        let token = sh.enable("movie|u|1", "video", 1);
        let at = now();
        assert_eq!(sh.pace().carries(at), 0, "unmeasured carries nobody");
        assert_eq!(sh.open("g1", &token, "movie|u|1", "video", at), Err(Refused::Full));
        sh.sent(1 << 20, Duration::from_millis(20), at);
        assert_eq!(sh.pace().bps(at), 0, "a short buffered send is no line");
        sh.sent(WANT_BPS / 8, Duration::from_secs(1), at);
        assert_eq!(sh.pace().carries(at), 1);
        assert!(sh.pace().words(at).contains("one guest") && sh.pace().words(at).contains("two may stutter"));
        assert_eq!(sh.open("g1", &token, "movie|u|1", "video", at), Ok(()));
        assert_eq!(sh.open("g2", &token, "movie|u|1", "video", at), Err(Refused::Full), "6 Mbit/s carries one guest, not two");
        // The first guest may open another range while counts against the same one share.
        assert_eq!(sh.open("g1", &token, "movie|u|1", "video", at), Ok(()));
        assert_eq!(sh.watching(), 1);
        sh.close("g1");
        assert_eq!(sh.watching(), 1, "a second range still open keeps the guest counted");
        sh.close("g1");
        assert_eq!(sh.watching(), 0);
        assert_eq!(sh.open("g2", &token, "movie|u|1", "video", at), Ok(()), "a seat is given back when its last stream closes");
        // A line at 9 Mbit/s carries two; after the figure ages out it carries nobody again.
        sh.sent(9_000_000 / 8, Duration::from_secs(1), at);
        assert_eq!(sh.pace().carries(at), 2);
        assert_eq!(sh.pace().carries(at + FRESH), 0, "an old figure is not trusted");
        // A frame-rate path that only ever reads small sends does not pretend the line is fast.
        let mut slow = Pace::default();
        slow.observe(FEW - 1, Duration::from_secs(10), at);
        assert_eq!(slow.bps(at), 0);
    }

    struct State {
        chunks: std::collections::VecDeque<Vec<u8>>,
        eof: bool,
        cancelled: bool,
        dropped: bool,
        /// True while the reader is blocked waiting for more upstream bytes.
        reading: bool,
        /// After cancel, the reader may be held here to model a moment before its connection closes.
        may_close: bool,
        gate_open: bool,
    }

    struct Fake {
        shared: Arc<(Mutex<State>, Condvar)>,
    }

    impl Read for Fake {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.cancelled {
                    st.reading = false;
                    while !st.may_close {
                        st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
                    }
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "closed"));
                }
                if let Some(mut chunk) = st.chunks.pop_front() {
                    st.reading = false;
                    let n = chunk.len().min(buf.len());
                    buf[..n].copy_from_slice(&chunk[..n]);
                    if n < chunk.len() {
                        st.chunks.push_front(chunk[n..].to_vec());
                    }
                    return Ok(n);
                }
                if st.eof {
                    st.reading = false;
                    return Ok(0);
                }
                st.reading = true;
                st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let (lock, cv) = &*self.shared;
            lock.lock().unwrap_or_else(|e| e.into_inner()).dropped = true;
            cv.notify_all();
        }
    }

    fn fake(with_chunk: Option<Vec<u8>>) -> (Arc<(Mutex<State>, Condvar)>, Cancel) {
        let shared = Arc::new((Mutex::new(State {
            chunks: with_chunk.into_iter().collect(), eof: false, cancelled: false, dropped: false, reading: false, may_close: true, gate_open: false,
        }), Condvar::new()));
        let c = shared.clone();
        let cancel = Cancel::new(move || {
            let (lock, cv) = &*c;
            lock.lock().unwrap_or_else(|e| e.into_inner()).cancelled = true;
            cv.notify_all();
        });
        (shared, cancel)
    }

    fn open_fake(shared: &Arc<(Mutex<State>, Condvar)>) -> Upstream {
        let c = shared.clone();
        let cancel = Cancel::new(move || {
            let (lock, cv) = &*c;
            lock.lock().unwrap_or_else(|e| e.into_inner()).cancelled = true;
            cv.notify_all();
        });
        Upstream::new(Fake { shared: shared.clone() }, cancel)
    }

    fn push(shared: &Arc<(Mutex<State>, Condvar)>, chunk: Vec<u8>) {
        let (lock, cv) = &**shared;
        lock.lock().unwrap_or_else(|e| e.into_inner()).chunks.push_back(chunk);
        cv.notify_all();
    }

    fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !ok() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Two guests of one live channel share one pull from the provider; a slow guest dropping does not stop the
    /// other, and after the last guest leaves a later guest opens one new pull.
    #[test]
    fn two_guests_of_one_live_channel_make_one_stream_at_the_provider() {
        let opened = Arc::new(AtomicUsize::new(0));
        let taps = Taps::with_read_limit(Duration::from_secs(60));
        let (shared, _cancel) = fake(None);
        let a = taps.watch("ada", "live|p|game", open_gate, {
            let opened = opened.clone();
            let shared = shared.clone();
            move || {
                opened.fetch_add(1, Ordering::SeqCst);
                Ok(open_fake(&shared))
            }
        }).unwrap();
        let b = taps.watch("bea", "live|p|game", open_gate, {
            let opened = opened.clone();
            let shared_b = shared.clone();
            move || {
                opened.fetch_add(1, Ordering::SeqCst);
                Ok(Upstream::new(Fake { shared: shared_b.clone() }, Cancel::new(|| {})))
            }
        }).unwrap();
        assert_eq!(opened.load(Ordering::SeqCst), 1, "two guests, one provider connection");
        wait_until("the shared pull to wait for a chunk", || {
            let (lock, _) = &*shared;
            lock.lock().unwrap_or_else(|e| e.into_inner()).reading
        });
        // A live channel may stay quiet longer than the short test watchdog; the long limit keeps both guests attached.
        std::thread::sleep(Duration::from_millis(450));
        push(&shared, b"hello".to_vec());
        let got = |rx: &Receiver<Outcome>| {
            match rx.recv_timeout(Duration::from_secs(4)) {
                Ok(Ok(c)) => c,
                other => panic!("expected a chunk, got {other:?}"),
            }
        };
        let (ca, cb) = (got(&a), got(&b));
        assert_eq!(&*ca, &b"hello"[..]);
        assert_eq!(&*cb, &b"hello"[..]);
        assert!(Arc::ptr_eq(&ca, &cb), "each chunk is copied once for all guests");
        // Another channel is its own pull.
        let (other_shared, _) = fake(None);
        let c = taps.watch("cy", "live|p|other", open_gate, {
            let opened = opened.clone();
            move || {
                opened.fetch_add(1, Ordering::SeqCst);
                Ok(open_fake(&other_shared))
            }
        }).unwrap();
        assert_eq!(opened.load(Ordering::SeqCst), 2);
        drop(c);
        taps.leave("cy", "live|p|other");
        taps.leave("ada", "live|p|game");
        assert!(taps.pulling("live|p|game"), "bea is still watching");
        taps.leave("bea", "live|p|game");
        wait_until("the last reader to close", || !taps.pulling("live|p|game"));
        let (new_shared, _) = fake(None);
        let d = taps.watch("dan", "live|p|game", open_gate, {
            let opened = opened.clone();
            move || {
                opened.fetch_add(1, Ordering::SeqCst);
                Ok(open_fake(&new_shared))
            }
        }).unwrap();
        assert_eq!(opened.load(Ordering::SeqCst), 3, "a later guest opens a new pull");
        drop(d);
        taps.leave("dan", "live|p|game");
        wait_until("the later reader to close", || !taps.pulling("live|p|game"));
    }

    /// The last guest leaving stops the pull and drops its source, so no orphaned reader keeps the provider connection.
    #[test]
    fn the_last_guest_leaving_stops_the_pull_and_drops_its_source() {
        struct Slow {
            reads: Arc<AtomicUsize>,
            dropped: Arc<AtomicBool>,
        }
        impl Read for Slow {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(5));
                self.reads.fetch_add(1, Ordering::SeqCst);
                if out.is_empty() {
                    return Ok(0);
                }
                out[0] = 7;
                Ok(1)
            }
        }
        impl Drop for Slow {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }
        let reads = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicBool::new(false));
        let taps = Taps::new();
        let (r, d) = (reads.clone(), dropped.clone());
        let rx = taps
            .watch("ada", "live|p|loop", open_gate, move || {
                Ok(Upstream::new(Slow { reads: r.clone(), dropped: d.clone() }, Cancel::new(|| {})))
            })
            .unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap().first(), Some(&7u8));
        taps.leave("ada", "live|p|loop");
        wait_until("the source to drop after the last guest leaves", || dropped.load(Ordering::SeqCst));
        let settled = reads.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(reads.load(Ordering::SeqCst), settled, "the orphaned pull keeps reading the provider");
        wait_until("the stopped pull to leave the registry", || !taps.pulling("live|p|loop"));
    }

    /// A pull that ends by itself closes every guest with the reason, leaves no stale channel entry, and a later watch
    /// opens a fresh upstream rather than replaying the ended one's history.
    #[test]
    fn an_ended_or_failed_upstream_closes_its_guests_and_frees_the_channel() {
        let taps = Taps::new();
        // EOF after one chunk.
        let (shared, _) = fake(Some(b"old".to_vec()));
        {
            let (lock, cv) = &*shared;
            lock.lock().unwrap_or_else(|e| e.into_inner()).eof = true;
            cv.notify_all();
        }
        let rx = taps.watch("ada", "live|eof", open_gate, {
            let shared = shared.clone();
            move || Ok(open_fake(&shared))
        }).unwrap();
        assert_eq!(&*rx.recv_timeout(Duration::from_secs(4)).unwrap().unwrap(), &b"old"[..]);
        let end = rx.recv_timeout(Duration::from_secs(4)).expect("the clean end is sent");
        assert!(end.is_ok_and(|chunk| chunk.is_empty()), "upstream EOF is a clean end, not an error");
        wait_until("the ended pull to leave the registry", || !taps.pulling("live|eof"));
        assert!(matches!(rx.recv_timeout(Duration::from_millis(50)), Err(RecvTimeoutError::Disconnected)), "the guest channel is closed");

        // A read error is passed on as that error, and the registry is free again.
        struct Bad;
        impl Read for Bad {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::ConnectionReset, "gone"))
            }
        }
        let err_rx = taps.watch("bea", "live|bad", open_gate, || {
            Ok(Upstream::new(Bad, Cancel::new(|| {})))
        }).unwrap();
        let err = err_rx.recv_timeout(Duration::from_secs(4)).expect("the read error is sent").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionReset);
        wait_until("the failed pull to leave the registry", || !taps.pulling("live|bad"));

        // A new pull starts fresh: no bytes from the old one's history.
        let (shared2, _) = fake(Some(b"new".to_vec()));
        let rx2 = taps.watch("cy", "live|eof", open_gate, {
            let shared2 = shared2.clone();
            move || Ok(open_fake(&shared2))
        }).unwrap();
        assert_eq!(&*rx2.recv_timeout(Duration::from_secs(4)).unwrap().unwrap(), &b"new"[..]);
        taps.leave("cy", "live|eof");
        wait_until("the new pull to close", || !taps.pulling("live|eof"));
    }

    /// While an old reader is still inside a blocked read, the channel stays reserved and a replacement's provider gate
    /// is acquired only after the old reader has actually closed; a silent read is also timed out by the watchdog.
    #[test]
    fn a_replacement_waits_for_the_blocked_reader_to_close_and_the_gate_comes_first() {
        let taps = Arc::new(Taps::new());
        let (shared, _) = fake(None);
        {
            let (lock, _cv) = &*shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.may_close = false;
        }
        // Gate guard marks when the provider gate is held and released.
        struct Gate(Arc<(Mutex<State>, Condvar)>);
        impl Drop for Gate {
            fn drop(&mut self) {
                let (lock, cv) = &*self.0;
                lock.lock().unwrap_or_else(|e| e.into_inner()).gate_open = false;
                cv.notify_all();
            }
        }
        let make_gate = |spare: Arc<(Mutex<State>, Condvar)>| {
            move || -> io::Result<Box<dyn Send>> {
                let (lock, cv) = &*spare;
                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                assert!(!st.gate_open, "the provider gate was already held when a replacement asked for it");
                st.gate_open = true;
                cv.notify_all();
                Ok(Box::new(Gate(spare.clone())))
            }
        };
        let gate1 = make_gate(shared.clone());
        let gate2 = make_gate(shared.clone());
        let rx1 = taps.watch("ada", "live|p|game", gate1, {
            let shared = shared.clone();
            move || {
                assert!(shared.0.lock().unwrap_or_else(|e| e.into_inner()).gate_open, "source opened before the gate");
                Ok(open_fake(&shared))
            }
        }).unwrap();
        wait_until("the first read to block", || {
            let (lock, _) = &*shared;
            lock.lock().unwrap_or_else(|e| e.into_inner()).reading
        });
        taps.leave("ada", "live|p|game");
        wait_until("the old read to be interrupted", || {
            shared.0.lock().unwrap_or_else(|e| e.into_inner()).cancelled
        });
        let taps2 = taps.clone();
        let old_shared = shared.clone();
        let (new_shared, _) = fake(None);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let out = taps2.watch("bea", "live|p|game", gate2, move || {
                assert!(old_shared.0.lock().unwrap_or_else(|e| e.into_inner()).dropped, "old reader was still open when its replacement opened");
                Ok(open_fake(&new_shared))
            });
            let _ = tx.send(out);
        });
        std::thread::sleep(Duration::from_millis(120));
        assert!(rx.try_recv().is_err(), "the replacement waits while the old reader holds the channel");
        assert!(taps.pulling("live|p|game"), "the channel reservation is kept until the old reader closes");
        {
            let (lock, cv) = &*shared;
            lock.lock().unwrap_or_else(|e| e.into_inner()).may_close = true;
            cv.notify_all();
        }
        let rx2 = rx.recv_timeout(Duration::from_secs(4)).expect("the replacement opens after the old reader closes").unwrap();
        taps.leave("bea", "live|p|game");
        drop((rx1, rx2));
        wait_until("the second reader to close", || !taps.pulling("live|p|game"));
        assert!(shared.0.lock().unwrap_or_else(|e| e.into_inner()).dropped, "the old upstream connection was closed");
    }

    /// A read that stays silent past the deadline is interrupted and its guests are told it timed out, so the channel
    /// is not held forever by a dead provider connection.
    #[test]
    fn a_silent_read_is_interrupted_at_the_deadline_and_reported() {
        let taps = Taps::with_read_limit(Duration::from_millis(50));
        let (shared, _) = fake(None);
        let rx = taps.watch("ada", "live|silent", open_gate, {
            let shared = shared.clone();
            move || Ok(open_fake(&shared))
        }).unwrap();
        let got = rx.recv_timeout(Duration::from_secs(4)).expect("the watchdog sends a terminal error");
        assert_eq!(got.unwrap_err().kind(), io::ErrorKind::TimedOut);
        wait_until("the timed out pull to leave the registry", || !taps.pulling("live|silent"));
        let (lock, _) = &*shared;
        assert!(lock.lock().unwrap_or_else(|e| e.into_inner()).dropped, "the upstream connection was closed");
    }

    /// A slow measurement takes away new admissions and says so, but never ends a stream already under way; finishing
    /// with another guest's name leaves that guest's stream alone too.
    #[test]
    fn a_slow_measurement_in_the_middle_does_not_end_a_running_stream() {
        let mut sh = Share::new("r1");
        let token = sh.enable("movie|u|1", "video", 1);
        let at = now();
        sh.sent(WANT_BPS / 8, Duration::from_secs(1), at);
        let (id, stop) = sh.begin("g1", &token, "movie|u|1", "video", 1, at).unwrap();
        let later = at + FRESH + Duration::from_secs(1);
        sh.sent(FEW, Duration::from_secs(120), later);
        assert_eq!(sh.pace().carries(later), 0, "the slow line carries nobody now");
        assert!(!stop.stopped(), "a stream already under way is not ended by a slow measurement");
        assert_eq!(sh.watching(), 1);
        assert_eq!(sh.open("g2", &token, "movie|u|1", "video", later), Err(Refused::Full), "a new guest is not let in");
        assert!(sh.pace().words(later).contains("too slow"), "and the host is told why: {}", sh.pace().words(later));
        sh.finish("bea", id);
        assert!(!stop.stopped(), "another guest's finish does not stop g1's stream");
        assert_eq!(sh.watching(), 1);
        sh.finish("g1", id);
        assert!(stop.stopped(), "its own finish stops it");
        assert_eq!(sh.watching(), 0);
    }

    /// A guest already let in keeps its place across a break retry even when the measured line has since dropped
    /// below what one stream needs; a new guest is still refused, and after leaving the old guest is new again.
    #[test]
    fn a_guest_already_let_in_keeps_its_place_across_a_retry_after_a_slow_measurement() {
        let mut sh = Share::new("r1");
        let token = sh.enable("movie|u|1", "video", 1);
        let at = now();
        sh.sent(WANT_BPS / 8, Duration::from_secs(1), at);
        let (id, stop) = sh.begin("g1", &token, "movie|u|1", "video", 1, at).unwrap();
        let later = at + FRESH + Duration::from_secs(1);
        sh.sent(3_500_000 / 8, Duration::from_secs(1), later);
        assert_eq!(sh.pace().carries(later), 0, "3.5 Mbit/s carries nobody now");
        sh.finish("g1", id);
        assert!(stop.stopped());
        let (id2, stop2) = sh.begin("g1", &token, "movie|u|1", "video", 1, later).expect("the guest's retry keeps its place");
        assert!(!stop2.stopped());
        assert!(matches!(sh.begin("g2", &token, "movie|u|1", "video", 1, later), Err(Refused::Full)), "a new guest is still refused");
        sh.left("g1");
        assert!(stop2.stopped());
        let _ = id2;
        assert!(matches!(sh.begin("g1", &token, "movie|u|1", "video", 1, later), Err(Refused::Full)), "after leaving the old guest is new again");
    }
}
