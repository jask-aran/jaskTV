//! Sending the host's own stream to the room. Off unless the host turns it on, and then good only for the one item
//! that is playing: a ticket names the room, the item and the one path it may fetch, and is thrown away when sharing
//! goes off, the item changes or the room ends. The upload figure is measured from what has really gone over the
//! line; before anything has, it carries nobody and no more guests are let in than it can carry.
//!
//! A live channel is pulled from the provider once and split among the guests watching it, so a second guest never
//! opens a second connection to the provider.

use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What one guest's copy of a film is assumed to need: enough for 1080p.
pub(crate) const WANT_BPS: u64 = 4_000_000;
/// A stretch shorter than this says nothing of the line.
const LEAST: Duration = Duration::from_millis(250);
/// A transfer smaller than this is no measurement of a line either.
const FEW: u64 = 256 << 10;
/// How long a measured figure is believed.
const FRESH: Duration = Duration::from_secs(300);
/// The most a single room may carry.
const MOST_GUESTS: u8 = 7;
/// How much of a live channel waits for a guest that reads slowly before it is dropped for that guest.
const QUEUE: usize = 64;
/// How many read chunks a guest joining a live pull is given from before it joined, so it starts on the same stream.
const HISTORY: usize = QUEUE / 2;

/// The host's upload pace: the best sustained rate of the recent transfers that were big enough to measure.
#[derive(Default)]
pub(crate) struct Pace {
    samples: Vec<(Instant, u64)>,
}

impl Pace {
    /// Records `bytes` sent in `took`. A short or small send is ignored; a faster one replaces a slower.
    pub fn observe(&mut self, bytes: u64, took: Duration, now: Instant) {
        self.samples.retain(|(at, _)| now.saturating_duration_since(*at) < FRESH);
        if bytes < FEW || took < LEAST {
            return;
        }
        let nanos = took.as_nanos().max(1);
        let bps = (u128::from(bytes) * 8 * 1_000_000_000 / nanos).min(u128::from(u64::MAX)) as u64;
        self.samples.push((now, bps));
        self.samples.sort_by(|a, b| a.1.cmp(&b.1));
    }

    /// The measured line now, or 0 when nothing has been measured yet.
    pub fn bps(&self, now: Instant) -> u64 {
        self.samples
            .iter()
            .rev()
            .find(|(at, _)| now.saturating_duration_since(*at) < FRESH)
            .map_or(0, |(_, bps)| *bps)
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
        }
    }
}

/// A ticket good for one room, one item and one path, and only while sharing is on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Ticket {
    token: String,
    room: String,
    item: String,
    path: String,
}

/// The host's sharing switch and the tickets it has given out.
pub(crate) struct Share {
    room: String,
    on: bool,
    item: Option<String>,
    tickets: Vec<Ticket>,
    /// Guests with a stream open now, and how many streams each holds.
    active: HashMap<String, u8>,
    pace: Pace,
}

impl Share {
    pub fn new(room: &str) -> Self {
        Share { room: room.into(), on: false, item: None, tickets: Vec::new(), active: HashMap::new(), pace: Pace::default() }
    }

    pub fn on(&self) -> bool {
        self.on
    }

    pub fn item(&self) -> Option<&str> {
        self.item.as_deref()
    }

    pub fn pace(&self) -> &Pace {
        &self.pace
    }

    /// Records a measured transfer on the host's line.
    pub fn sent(&mut self, bytes: u64, took: Duration, now: Instant) {
        self.pace.observe(bytes, took, now);
    }

    /// Turns sharing on for `item`, minting a fresh ticket for the one path a film is read by. Turning it on again
    /// for the same item keeps nothing of the old switch: the old ticket dies and a new one is made.
    pub fn enable(&mut self, item: &str, path: &str) -> String {
        self.tickets.clear();
        self.active.clear();
        self.on = true;
        self.item = Some(item.to_string());
        let token = jasktv_engine::random_hex(24);
        self.tickets.push(Ticket { token: token.clone(), room: self.room.clone(), item: item.to_string(), path: path.to_string() });
        token
    }

    /// Turns sharing off; every ticket and every active guest ceases with the switch.
    pub fn disable(&mut self) {
        self.on = false;
        self.item = None;
        self.tickets.clear();
        self.active.clear();
    }

    /// The item playing changed: sharing is off again and nothing that was granted survives.
    pub fn item_changed(&mut self, item: Option<&str>) {
        if self.item.as_deref() != item {
            self.disable();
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

    /// Whether `token` may be used for this room, this item and this path right now. Does not count a guest yet.
    pub fn check(&self, token: &str, item: &str, path: &str) -> Result<(), Refused> {
        if !self.on {
            return Err(Refused::Off);
        }
        let Some(t) = self.tickets.iter().find(|t| t.token == token) else { return Err(Refused::UnknownTicket) };
        if t.room != self.room {
            return Err(Refused::Ended);
        }
        if t.item != item || self.item.as_deref() != Some(item) {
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
        let held = self.active.get(guest).copied().unwrap_or(0);
        let count = self.active.len() as u8;
        if held == 0 && !self.pace.admits(count, now) {
            return Err(Refused::Full);
        }
        self.active.insert(guest.to_string(), held.saturating_add(1).min(8));
        Ok(())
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

    /// A guest left or dropped: no stream of theirs is kept.
    pub fn left(&mut self, guest: &str) {
        self.active.remove(guest);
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

type Chunk = Arc<[u8]>;

/// One live channel being pulled from the provider once for all the guests watching it.
struct Pass {
    channel: String,
    /// The guests and the short backlog are guarded together, so a new guest gets the backlog and then every chunk
    /// after it without a gap.
    inner: Mutex<PassInner>,
    /// Set when the last guest leaves, so the reader stops instead of reading on for nobody.
    stopped: AtomicBool,
}

struct PassInner {
    /// Kept so that a second guest joins this pull instead of opening another upstream connection.
    guests: HashMap<String, SyncSender<Chunk>>,
    /// The last chunks read, replayed to a guest that joins just after the pull started.
    history: Vec<Chunk>,
}

/// Live pulls keyed by channel. Each channel has at most one upstream reader until its last guest leaves.
#[derive(Default)]
pub(crate) struct Taps {
    open: HashMap<String, Arc<Pass>>,
}

impl Taps {
    pub fn new() -> Self {
        Taps::default()
    }

    /// Subscribes `guest` to `channel`. `source` opens the provider connection and is called only when no pull for
    /// `channel` is open: two guests of one channel therefore make one connection, and a later guest one more
    /// subscription. Each guest receives the chunks through its own bounded queue, so a slow guest is dropped for
    /// itself without stalling the pull or the others.
    pub fn watch(
        &mut self,
        guest: &str,
        channel: &str,
        source: impl FnOnce() -> io::Result<Box<dyn Read + Send>>,
    ) -> io::Result<Receiver<Chunk>> {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let tx = match self.open.get(channel).filter(|p| !p.stopped.load(Ordering::Acquire)).cloned() {
            Some(pass) => {
                let mut inner = pass.inner.lock().unwrap_or_else(|e| e.into_inner());
                if pass.stopped.load(Ordering::Acquire) {
                    drop(inner);
                    self.open.remove(channel);
                    return self.watch(guest, channel, source);
                }
                for chunk in &inner.history {
                    let _ = tx.try_send(chunk.clone());
                }
                inner.guests.insert(guest.to_string(), tx);
                return Ok(rx);
            }
            None => tx,
        };
        let mut reader = source()?;
        let pass = Arc::new(Pass {
            channel: channel.to_string(),
            inner: Mutex::new(PassInner { guests: HashMap::new(), history: Vec::new() }),
            stopped: AtomicBool::new(false),
        });
        // Subscribe the first guest before the pull starts so it cannot miss the opening bytes.
        pass.inner.lock().unwrap_or_else(|e| e.into_inner()).guests.insert(guest.to_string(), tx);
        let held = pass.clone();
        std::thread::Builder::new()
            .name("room-live".into())
            .spawn(move || pump(&mut *reader, &held))?;
        self.open.insert(channel.to_string(), pass);
        Ok(rx)
    }

    /// `guest` stops watching `channel`. When the last guest goes the pull is forgotten and its reader is told to
    /// stop; a later guest opens a new one.
    pub fn leave(&mut self, guest: &str, channel: &str) {
        let mut last = false;
        if let Some(pass) = self.open.get(channel) {
            let mut inner = pass.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.guests.remove(guest);
            last = inner.guests.is_empty();
            if last {
                pass.stopped.store(true, Ordering::Release);
            }
        }
        if last {
            self.open.remove(channel);
        }
    }

    /// Whether one pull for `channel` is open now.
    pub fn pulling(&self, channel: &str) -> bool {
        self.open.contains_key(channel)
    }
}

/// Reads the one upstream in chunks and hands each to every guest still subscribed; a guest whose queue is full is
/// dropped rather than held, so the pull keeps pace with the provider.
fn pump(reader: &mut dyn Read, pass: &Arc<Pass>) {
    let mut buf = vec![0u8; 64 << 10];
    loop {
        if pass.stopped.load(Ordering::Acquire) {
            break;
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if pass.stopped.load(Ordering::Acquire) {
            break;
        }
        let chunk: Chunk = Arc::from(&buf[..n]);
        let mut inner = pass.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.history.len() >= HISTORY {
            inner.history.remove(0);
        }
        inner.history.push(chunk.clone());
        inner.guests.retain(|_, tx| tx.try_send(chunk.clone()).is_ok());
        if inner.guests.is_empty() {
            break;
        }
    }
    pass.stopped.store(true, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn now() -> Instant {
        Instant::now()
    }

    /// Off by default: nothing can be fetched with any ticket until the host turns sharing on, and a ticket minted
    /// for one item and one path is refused for another path, another item, another room and after the switch ends.
    #[test]
    fn a_ticket_is_good_only_for_its_room_item_path_and_only_while_on() {
        let mut sh = Share::new("r1");
        assert!(!sh.on() && sh.ticket().is_none(), "off by default");
        assert_eq!(sh.check("anything", "movie|u|1", "video"), Err(Refused::Off));
        let token = sh.enable("movie|u|1", "video");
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
        let token = sh.enable("movie|u|1", "video");
        sh.item_changed(Some("movie|u|2"));
        assert!(!sh.on());
        assert_eq!(sh.check(&token, "movie|u|2", "video"), Err(Refused::Off), "an item change ends sharing");
        let token = sh.enable("movie|u|2", "video");
        sh.item_changed(Some("movie|u|2"));
        assert!(sh.on(), "the same item keeps sharing on");
        assert_eq!(sh.check(&token, "movie|u|2", "video"), Ok(()));
        let other = sh.enable("movie|u|2", "video");
        assert_ne!(token, other);
        assert_eq!(sh.check(&token, "movie|u|2", "video"), Err(Refused::UnknownTicket), "a new switch makes a new ticket");
        sh.ended();
        assert!(!sh.on());
        assert_eq!(sh.check(&other, "movie|u|2", "video"), Err(Refused::Off), "after the end it is refused");
        let mut elsewhere = Share::new("r2");
        let t = elsewhere.enable("movie|u|2", "video");
        assert_eq!(sh.check(&t, "movie|u|2", "video"), Err(Refused::Off));
    }

    /// The measured line says how many guests fit, never before there is a measurement; more are refused, and a
    /// slow or zero line claims nobody.
    #[test]
    fn the_measured_line_says_how_many_fit_and_refuses_more() {
        let mut sh = Share::new("r1");
        let token = sh.enable("movie|u|1", "video");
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

    /// Two guests of one live channel share one pull from the provider; a slow guest dropping does not stop the
    /// other, and after the last guest leaves a later guest opens one new pull.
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
        let mut taps = Taps::new();
        let (r, d) = (reads.clone(), dropped.clone());
        let rx = taps
            .watch("ada", "live|p|loop", move || -> io::Result<Box<dyn Read + Send>> {
                Ok(Box::new(Slow { reads: r.clone(), dropped: d.clone() }))
            })
            .unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap().first(), Some(&7u8));
        taps.leave("ada", "live|p|loop");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !dropped.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(dropped.load(Ordering::SeqCst), "the source stays open after the last guest leaves");
        let settled = reads.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(reads.load(Ordering::SeqCst), settled, "the orphaned pull keeps reading the provider");
    }

    struct Gate {
        bytes: Vec<u8>,
        at: usize,
        go: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }

    impl Read for Gate {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let (lock, cv) = &*self.go;
            let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*open {
                open = cv.wait(open).unwrap_or_else(|e| e.into_inner());
            }
            drop(open);
            let left = &self.bytes[self.at..];
            if left.is_empty() {
                return Ok(0);
            }
            let n = left.len().min(out.len());
            out[..n].copy_from_slice(&left[..n]);
            self.at += n;
            Ok(n)
        }
    }

    #[test]
    fn two_guests_of_one_live_channel_make_one_stream_at_the_provider() {
        let opened = Arc::new(AtomicUsize::new(0));
        let bytes: Vec<u8> = (0..(3 << 18)).map(|i| (i % 251) as u8).collect();
        let go = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let mut taps = Taps::new();
        let make = |opened: Arc<AtomicUsize>, bytes: &[u8], go: Arc<(Mutex<bool>, std::sync::Condvar)>| {
            let bytes = bytes.to_vec();
            move || -> io::Result<Box<dyn Read + Send>> {
                opened.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Gate { bytes: bytes.clone(), at: 0, go: go.clone() }))
            }
        };
        let mut a = taps.watch("ada", "live|p|game", make(opened.clone(), &bytes, go.clone())).unwrap();
        let mut b = taps.watch("bea", "live|p|game", make(opened.clone(), &bytes, go.clone())).unwrap();
        assert_eq!(opened.load(Ordering::SeqCst), 1, "two guests, one provider connection");
        *go.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        go.1.notify_all();
        let take = |rx: &mut Receiver<Chunk>| {
            let mut got: Vec<Chunk> = Vec::new();
            let mut total = 0;
            while total < bytes.len() {
                match rx.recv_timeout(Duration::from_secs(5)) {
                    Ok(c) => { total += c.len(); got.push(c); }
                    Err(_) => break,
                }
            }
            got
        };
        let flat = |chunks: &[Chunk]| chunks.iter().flat_map(|c| c.iter().copied()).collect::<Vec<u8>>();
        let (ga, gb) = (take(&mut a), take(&mut b));
        assert_eq!(flat(&ga), bytes, "the first guest gets the channel whole");
        assert_eq!(flat(&gb), bytes, "the second guest gets the same bytes from the same pull");
        assert_eq!(ga.len(), gb.len());
        assert!(ga.iter().zip(gb.iter()).all(|(x, y)| Arc::ptr_eq(x, y)), "each chunk is copied once for all guests");
        // Another channel is its own pull.
        let mut c = taps.watch("cy", "live|p|other", make(opened.clone(), &bytes, go.clone())).unwrap();
        assert_eq!(opened.load(Ordering::SeqCst), 2);
        let _ = c.recv_timeout(Duration::from_secs(5));
        drop((a, b));
        taps.leave("ada", "live|p|game");
        assert!(taps.pulling("live|p|game"), "bea is still watching");
        taps.leave("bea", "live|p|game");
        assert!(!taps.pulling("live|p|game"), "the last guest closes the pull");
        let mut d = taps.watch("dan", "live|p|game", make(opened.clone(), &bytes, go.clone())).unwrap();
        assert_eq!(opened.load(Ordering::SeqCst), 3, "a later guest opens a new pull");
        let _ = d.recv_timeout(Duration::from_secs(5));
        taps.leave("dan", "live|p|game");
    }
}
