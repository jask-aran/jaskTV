//! One room's state, with no networking and no clock in it: every call that cares about time is given `now_ms`, so tests
//! can make time up. Per rendition it keeps the latest INIT and a ring of parts (`Bytes`, shared: a viewer is a cursor
//! into the ring and is never given a copy). The ring is bounded by a time window and by bytes.
use crate::wire::{Header, Kind, RenditionInfo, ToViewer, WireError};
use bytes::Bytes;
use std::collections::{HashMap, VecDeque};

pub type ViewerId = u64;

/// What a viewer is to be sent next: a control message, or one binary message exactly as the host sent it.
#[derive(Clone, Debug)]
pub enum Out {
    Json(ToViewer),
    Bin(Bytes),
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// How long a part is kept after it arrived.
    pub window_ms: u64,
    /// The most all parts of the room may hold together.
    pub max_bytes: usize,
    /// A viewer of a recorded (not live) stream starts at the oldest key-frame part no further back than this.
    pub back_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config { window_ms: 40_000, max_bytes: 96 << 20, back_ms: 10_000 }
    }
}

struct Stored {
    hdr: Header,
    data: Bytes,
    at_ms: u64,
}

#[derive(Default)]
struct Core {
    renditions: Vec<RenditionInfo>,
    live: bool,
    epoch: u32,
    /// A host that came back may count again from the start; its first message then sets the epoch, whatever it is.
    rebase: bool,
    inits: [Option<Bytes>; 3],
    parts: [VecDeque<Stored>; 3],
    held: usize,
    /// The latest STATE, and how many have arrived (a viewer is sent each one it hasn't had).
    state: Option<(u64, Bytes)>,
    state_count: u64,
    /// Set when the host ended the room; holds its END message if it sent one.
    ended: Option<Option<Bytes>>,
}

struct Viewer {
    target: u8,
    why: &'static str,
    cur: Option<u8>,
    /// The seq of the next part to send from the current rendition.
    cursor: u64,
    /// Where in media time what has been sent ends.
    end_ms: u64,
    sent_room: bool,
    state_seen: u64,
    pending: VecDeque<Out>,
    finished: bool,
    skipped: u64,
}

pub struct Room {
    cfg: Config,
    core: Core,
    max_viewers: Option<u32>,
    next_id: ViewerId,
    viewers: HashMap<ViewerId, Viewer>,
}

impl Room {
    pub fn new(cfg: Config) -> Room {
        Room { cfg, core: Core::default(), max_viewers: None, next_id: 1, viewers: HashMap::new() }
    }

    /// The host opened the room, or came back to it. Viewers stay where they are.
    pub fn open(&mut self, renditions: Vec<RenditionInfo>, live: bool, max_viewers: Option<u32>) {
        self.max_viewers = max_viewers;
        self.core.live = live;
        self.core.rebase = true;
        self.core.ended = None;
        self.set_renditions(renditions);
    }

    pub fn set_renditions(&mut self, renditions: Vec<RenditionInfo>) {
        let n = renditions.len();
        for i in n..3 {
            self.core.inits[i] = None;
            self.core.parts[i].clear();
        }
        self.core.held = self.core.parts.iter().flatten().map(|s| s.data.len()).sum();
        self.core.renditions = renditions;
        for v in self.viewers.values_mut() {
            if v.cur.map_or(false, |c| usize::from(c) >= n) {
                v.cur = None;
            }
        }
    }

    pub fn bps(&self) -> Vec<u64> {
        self.core.renditions.iter().map(|r| r.bps).collect()
    }

    pub fn is_ended(&self) -> bool {
        self.core.ended.is_some()
    }

    /// The host is done: viewers get what is left, then are told it ended.
    pub fn end(&mut self) {
        if self.core.ended.is_none() {
            self.core.ended = Some(None);
        }
    }

    /// One message from the host. Anything that is not well formed is an error; anything stale is dropped quietly.
    pub fn ingest(&mut self, now_ms: u64, data: Bytes) -> Result<(), WireError> {
        let hdr = Header::parse(&data)?;
        match hdr.kind {
            Kind::State => {
                self.core.state_count += 1;
                self.core.state = Some((self.core.state_count, data));
            }
            Kind::End => self.core.ended = Some(Some(data)),
            Kind::Init | Kind::Part => {
                let r = usize::from(hdr.rendition);
                if r >= self.core.renditions.len() {
                    return Err(WireError::Rendition);
                }
                if hdr.epoch != self.core.epoch && (hdr.epoch > self.core.epoch || self.core.rebase) {
                    self.new_epoch(hdr.epoch);
                } else if hdr.epoch != self.core.epoch {
                    return Ok(());
                }
                self.core.rebase = false;
                if hdr.kind == Kind::Init {
                    self.core.inits[r] = Some(data);
                } else {
                    if self.core.parts[r].back().map_or(false, |s| s.hdr.seq >= hdr.seq) {
                        return Ok(());
                    }
                    self.core.held += data.len();
                    self.core.parts[r].push_back(Stored { hdr, data, at_ms: now_ms });
                    self.evict(now_ms);
                }
            }
        }
        Ok(())
    }

    /// Time passing with nothing arriving still ages parts out.
    pub fn tick(&mut self, now_ms: u64) {
        self.evict(now_ms);
    }

    fn new_epoch(&mut self, epoch: u32) {
        self.core.epoch = epoch;
        self.core.inits = Default::default();
        self.core.parts = Default::default();
        self.core.held = 0;
        for v in self.viewers.values_mut() {
            v.cur = None;
            v.cursor = 0;
            v.end_ms = 0;
            v.pending.clear();
        }
    }

    fn evict(&mut self, now_ms: u64) {
        let cutoff = now_ms.saturating_sub(self.cfg.window_ms);
        let c = &mut self.core;
        for ring in c.parts.iter_mut() {
            while ring.front().map_or(false, |s| s.at_ms < cutoff) {
                if let Some(s) = ring.pop_front() {
                    c.held -= s.data.len();
                }
            }
        }
        // Over the byte limit: the oldest part of any rendition goes first. One part is always kept.
        while c.held > self.cfg.max_bytes {
            let oldest = (0..3).filter(|&i| !c.parts[i].is_empty()).min_by_key(|&i| c.parts[i].front().map_or(u64::MAX, |s| s.at_ms));
            let Some(i) = oldest else { break };
            if c.parts.iter().map(|p| p.len()).sum::<usize>() <= 1 {
                break;
            }
            if let Some(s) = c.parts[i].pop_front() {
                c.held -= s.data.len();
            }
        }
    }

    pub fn held_bytes(&self) -> usize {
        self.core.held
    }

    pub fn held_parts(&self, rendition: usize) -> usize {
        self.core.parts.get(rendition).map_or(0, |p| p.len())
    }

    pub fn viewer_count(&self) -> u32 {
        self.viewers.len() as u32
    }

    pub fn is_full(&self) -> bool {
        self.max_viewers.map_or(false, |m| self.viewers.len() >= m as usize)
    }

    /// A new viewer wanting `target`; it is sent ROOM, STATE, INIT and then parts, as `next` is asked.
    pub fn add_viewer(&mut self, target: u8) -> ViewerId {
        let id = self.next_id;
        self.next_id += 1;
        self.viewers.insert(
            id,
            Viewer {
                target,
                why: "auto",
                cur: None,
                cursor: 0,
                end_ms: 0,
                sent_room: false,
                state_seen: 0,
                pending: VecDeque::new(),
                finished: false,
                skipped: 0,
            },
        );
        id
    }

    pub fn remove_viewer(&mut self, id: ViewerId) {
        self.viewers.remove(&id);
    }

    /// Which rendition the viewer should be on. The change itself waits for a key-frame part.
    /// True when the target changed.
    pub fn set_target(&mut self, id: ViewerId, target: u8, why: &'static str) -> bool {
        match self.viewers.get_mut(&id) {
            Some(v) if v.target != target => {
                v.target = target;
                v.why = why;
                true
            }
            _ => false,
        }
    }

    /// Jump the viewer to the newest key-frame part now, on the rendition it is on (it was about to run dry).
    pub fn skip(&mut self, id: ViewerId) {
        let Some(v) = self.viewers.get_mut(&id) else { return };
        let Some(cur) = v.cur else { return };
        if let Some(s) = self.core.parts[usize::from(cur)].iter().rev().find(|s| s.hdr.key()) {
            if s.hdr.seq > v.cursor {
                v.cursor = s.hdr.seq;
                v.skipped += 1;
            }
        }
    }

    pub fn viewer_rendition(&self, id: ViewerId) -> Option<u8> {
        self.viewers.get(&id)?.cur
    }

    pub fn viewer_skips(&self, id: ViewerId) -> u64 {
        self.viewers.get(&id).map_or(0, |v| v.skipped)
    }

    /// The renditions somebody is watching (or about to), lowest first. Nothing is assumed about rendition 0.
    pub fn wanted(&self) -> Vec<u8> {
        let mut w: Vec<u8> = self.viewers.values().map(|v| self.clamp(v.target)).collect();
        w.sort_unstable();
        w.dedup();
        w
    }

    /// How many viewers have each rendition as their target.
    pub fn counts(&self) -> Vec<u32> {
        let mut by = vec![0u32; self.core.renditions.len()];
        for v in self.viewers.values() {
            if let Some(c) = by.get_mut(usize::from(self.clamp(v.target))) {
                *c += 1;
            }
        }
        by
    }

    fn clamp(&self, t: u8) -> u8 {
        t.min(self.core.renditions.len().saturating_sub(1) as u8)
    }

    /// The next message for this viewer, or None when it has had everything there is for now.
    pub fn next(&mut self, id: ViewerId) -> Option<Out> {
        let v = self.viewers.get_mut(&id)?;
        Self::step(&self.core, &self.cfg, v)
    }

    fn step(c: &Core, cfg: &Config, v: &mut Viewer) -> Option<Out> {
        if let Some(o) = v.pending.pop_front() {
            return Some(o);
        }
        if v.finished {
            return None;
        }
        if !v.sent_room {
            v.sent_room = true;
            return Some(Out::Json(ToViewer::Room { renditions: c.renditions.clone(), live: c.live }));
        }
        if let Some((count, b)) = &c.state {
            if v.state_seen != *count {
                v.state_seen = *count;
                return Some(Out::Bin(b.clone()));
            }
        }
        let n = c.renditions.len();
        if n == 0 {
            return None;
        }
        let want = usize::from(v.target).min(n - 1);
        let Some(cur) = v.cur.map(usize::from) else {
            let Some(init) = c.inits[want].as_ref() else { return Self::idle(c, v) };
            let Some(idx) = Self::start_index(c, cfg, want) else { return Self::idle(c, v) };
            v.cur = Some(want as u8);
            v.cursor = c.parts[want][idx].hdr.seq;
            v.pending.push_back(Out::Bin(init.clone()));
            return Some(Out::Json(ToViewer::Now { rendition: want as u8, why: v.why }));
        };
        if cur >= n {
            v.cur = None;
            return Self::step(c, cfg, v);
        }
        if cur != want {
            let to = c.parts[want].iter().find(|s| s.hdr.key() && s.hdr.media_ms >= v.end_ms);
            if let (Some(init), Some(s)) = (c.inits[want].as_ref(), to) {
                // First finish what the current rendition has before that key frame, so nothing is skipped.
                let behind = c.parts[cur].iter().any(|p| p.hdr.seq >= v.cursor && p.hdr.media_ms < s.hdr.media_ms);
                if !behind {
                    v.cur = Some(want as u8);
                    v.cursor = s.hdr.seq;
                    v.pending.push_back(Out::Bin(init.clone()));
                    return Some(Out::Json(ToViewer::Now { rendition: want as u8, why: v.why }));
                }
            }
        }
        let ring = &c.parts[cur];
        let mut i = ring.partition_point(|s| s.hdr.seq < v.cursor);
        if i == 0 && ring.front().map_or(false, |s| s.hdr.seq > v.cursor) {
            // The part this viewer was due has gone from the ring: carry on from the newest key frame.
            match ring.iter().rposition(|s| s.hdr.key()) {
                Some(k) => {
                    i = k;
                    v.skipped += 1;
                }
                None => return Self::idle(c, v),
            }
        }
        match ring.get(i) {
            Some(s) => {
                v.cursor = s.hdr.seq + 1;
                v.end_ms = s.hdr.media_ms + u64::from(s.hdr.len_ms);
                Some(Out::Bin(s.data.clone()))
            }
            None => Self::idle(c, v),
        }
    }

    /// Nothing to send: if the room has ended, say so (once) and finish.
    fn idle(c: &Core, v: &mut Viewer) -> Option<Out> {
        let Some(end) = &c.ended else { return None };
        v.finished = true;
        v.pending.push_back(Out::Json(ToViewer::Gone { why: "ended" }));
        match end {
            Some(b) => Some(Out::Bin(b.clone())),
            None => v.pending.pop_front(),
        }
    }

    /// Where a new viewer of this rendition starts: the newest key-frame part when live, otherwise the oldest key-frame
    /// part still held that is no more than `back_ms` behind the newest part.
    fn start_index(c: &Core, cfg: &Config, r: usize) -> Option<usize> {
        let ring = &c.parts[r];
        let newest = ring.back()?;
        if !c.live {
            let found = ring.iter().position(|s| s.hdr.key() && s.hdr.media_ms + cfg.back_ms >= newest.hdr.media_ms);
            if found.is_some() {
                return found;
            }
        }
        ring.iter().rposition(|s| s.hdr.key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(bps: &[u64]) -> Vec<RenditionInfo> {
        bps.iter().map(|&b| RenditionInfo { bps: b, w: 0, h: 0, codec: "x".into() }).collect()
    }

    fn init(r: u8, epoch: u32) -> Bytes {
        Header { kind: Kind::Init, rendition: r, flags: 0, epoch, seq: 0, media_ms: 0, len_ms: 0 }.build(b"init")
    }

    /// Parts are a second long; every `every`th begins with a key frame.
    fn part(r: u8, epoch: u32, seq: u64, every: u64) -> Bytes {
        let flags = u8::from(seq % every == 0);
        Header { kind: Kind::Part, rendition: r, flags, epoch, seq, media_ms: seq * 1000, len_ms: 1000 }.build(&[r; 100])
    }

    fn drain(room: &mut Room, id: ViewerId) -> Vec<Out> {
        let mut v = Vec::new();
        while let Some(o) = room.next(id) {
            v.push(o);
        }
        v
    }

    fn seqs(outs: &[Out]) -> Vec<(Kind, u64)> {
        outs.iter()
            .filter_map(|o| match o {
                Out::Bin(b) => Header::parse(b).ok().map(|h| (h.kind, h.seq)),
                _ => None,
            })
            .collect()
    }

    fn room(live: bool, bps: &[u64]) -> Room {
        let mut r = Room::new(Config::default());
        r.open(info(bps), live, None);
        r
    }

    #[test]
    fn late_joiner_starts_on_a_key_frame() {
        let mut r = room(true, &[1000]);
        r.ingest(0, init(0, 1)).unwrap();
        for s in 0..20 {
            r.ingest(s * 1000, part(0, 1, s, 5)).unwrap();
        }
        let v = r.add_viewer(0);
        let outs = drain(&mut r, v);
        assert!(matches!(outs[0], Out::Json(ToViewer::Room { .. })));
        assert!(matches!(outs[1], Out::Json(ToViewer::Now { rendition: 0, .. })));
        // Live: INIT, then from the newest key frame (seq 15) to the end.
        let got = seqs(&outs);
        assert_eq!(got[0].0, Kind::Init);
        let parts: Vec<u64> = got.iter().skip(1).map(|g| g.1).collect();
        assert_eq!(parts, vec![15, 16, 17, 18, 19]);
        // A new part reaches the same viewer, in order.
        r.ingest(20_000, part(0, 1, 20, 5)).unwrap();
        assert_eq!(seqs(&drain(&mut r, v)), vec![(Kind::Part, 20)]);
    }

    #[test]
    fn not_live_starts_at_the_oldest_key_frame_within_ten_seconds() {
        let mut r = room(false, &[1000]);
        r.ingest(0, init(0, 1)).unwrap();
        for s in 0..30 {
            r.ingest(s * 100, part(0, 1, s, 4)).unwrap();
        }
        let v = r.add_viewer(0);
        let got = seqs(&drain(&mut r, v));
        // Newest media is 29 s; the oldest key frame at 19 s or later is seq 20.
        assert_eq!(got[1].1, 20);
    }

    #[test]
    fn viewer_gets_state_before_init() {
        let mut r = room(true, &[1000]);
        let st = Header { kind: Kind::State, rendition: 0, flags: 0, epoch: 1, seq: 1, media_ms: 0, len_ms: 0 }.build(b"sealed");
        r.ingest(0, st).unwrap();
        r.ingest(0, init(0, 1)).unwrap();
        r.ingest(0, part(0, 1, 0, 1)).unwrap();
        let v = r.add_viewer(0);
        let got = seqs(&drain(&mut r, v));
        assert_eq!(got[0].0, Kind::State);
        assert_eq!(got[1].0, Kind::Init);
    }

    #[test]
    fn new_epoch_drops_old_parts_and_restarts_viewers() {
        let mut r = room(true, &[1000]);
        r.ingest(0, init(0, 1)).unwrap();
        for s in 0..5 {
            r.ingest(0, part(0, 1, s, 1)).unwrap();
        }
        let v = r.add_viewer(0);
        drain(&mut r, v);
        r.ingest(10, init(0, 2)).unwrap();
        assert_eq!(r.held_parts(0), 0);
        // Old epoch messages are stale now.
        r.ingest(10, part(0, 1, 9, 1)).unwrap();
        assert_eq!(r.held_parts(0), 0);
        r.ingest(10, part(0, 2, 0, 1)).unwrap();
        let got = seqs(&drain(&mut r, v));
        assert_eq!(got, vec![(Kind::Init, 0), (Kind::Part, 0)]);
    }

    #[test]
    fn a_host_that_came_back_may_restart_its_epoch() {
        let mut r = room(true, &[1000]);
        r.ingest(0, init(0, 9)).unwrap();
        r.ingest(0, part(0, 9, 0, 1)).unwrap();
        r.open(info(&[1000]), true, None);
        r.ingest(1, init(0, 1)).unwrap();
        r.ingest(1, part(0, 1, 0, 1)).unwrap();
        assert_eq!(r.held_parts(0), 1);
    }

    #[test]
    fn slow_viewer_skips_and_fast_one_gets_every_part() {
        let mut r = Room::new(Config { window_ms: 5_000, max_bytes: 1 << 20, back_ms: 10_000 });
        r.open(info(&[1000]), true, None);
        r.ingest(0, init(0, 1)).unwrap();
        let fast = r.add_viewer(0);
        let slow = r.add_viewer(0);
        let mut fast_got = Vec::new();
        let mut slow_got = Vec::new();
        for s in 0..40u64 {
            r.ingest(s * 1000, part(0, 1, s, 4)).unwrap();
            fast_got.extend(seqs(&drain(&mut r, fast)));
            if s == 0 || s == 39 {
                slow_got.extend(seqs(&drain(&mut r, slow)));
            }
        }
        let fast_parts: Vec<u64> = fast_got.iter().filter(|g| g.0 == Kind::Part).map(|g| g.1).collect();
        assert_eq!(fast_parts, (0..40).collect::<Vec<u64>>());
        let slow_parts: Vec<u64> = slow_got.iter().filter(|g| g.0 == Kind::Part).map(|g| g.1).collect();
        // Slow saw seq 0, then jumped to the newest key frame (36) and went on from there.
        assert_eq!(slow_parts, vec![0, 36, 37, 38, 39]);
        assert_eq!(r.viewer_skips(slow), 1);
        assert_eq!(r.viewer_skips(fast), 0);
        assert!(r.held_parts(0) <= 6);
    }

    #[test]
    fn byte_limit_bounds_the_ring() {
        let mut r = Room::new(Config { window_ms: 1_000_000, max_bytes: 1000, back_ms: 10_000 });
        r.open(info(&[1000]), true, None);
        for s in 0..100u64 {
            r.ingest(s, part(0, 1, s, 1)).unwrap();
        }
        assert!(r.held_bytes() <= 1000);
        assert!(r.held_parts(0) >= 1);
    }

    #[test]
    fn rendition_changes_only_at_a_key_frame_and_inits_first() {
        let mut r = room(true, &[2000, 1000]);
        r.ingest(0, init(0, 1)).unwrap();
        r.ingest(0, init(1, 1)).unwrap();
        for s in 0..4u64 {
            r.ingest(0, part(0, 1, s, 4)).unwrap();
            r.ingest(0, part(1, 1, s, 4)).unwrap();
        }
        let v = r.add_viewer(1);
        let got = seqs(&drain(&mut r, v));
        assert_eq!(got, vec![(Kind::Init, 0), (Kind::Part, 0), (Kind::Part, 1), (Kind::Part, 2), (Kind::Part, 3)]);
        assert_eq!(r.viewer_rendition(v), Some(1));
        assert!(r.set_target(v, 0, "auto"));
        // Parts 4..6 are not key frames: the viewer stays on rendition 1.
        for s in 4..7u64 {
            r.ingest(0, part(0, 1, s, 8)).unwrap();
            r.ingest(0, part(1, 1, s, 8)).unwrap();
        }
        let got = drain(&mut r, v);
        assert!(got.iter().all(|o| !matches!(o, Out::Json(_))));
        assert_eq!(seqs(&got).iter().map(|g| g.1).collect::<Vec<_>>(), vec![4, 5, 6]);
        assert_eq!(r.viewer_rendition(v), Some(1));
        // Part 8 begins a key frame in both: the viewer moves, with a Now and the INIT of rendition 0 before it.
        r.ingest(0, part(0, 1, 7, 8)).unwrap();
        r.ingest(0, part(1, 1, 7, 8)).unwrap();
        r.ingest(0, part(0, 1, 8, 8)).unwrap();
        r.ingest(0, part(1, 1, 8, 8)).unwrap();
        let got = drain(&mut r, v);
        assert!(matches!(got[0], Out::Bin(_)));
        assert_eq!(seqs(&got[..1]), vec![(Kind::Part, 7)]);
        assert!(matches!(got[1], Out::Json(ToViewer::Now { rendition: 0, .. })));
        match &got[2] {
            Out::Bin(b) => assert_eq!(Header::parse(b).unwrap().kind, Kind::Init),
            _ => panic!("INIT must follow Now"),
        }
        match &got[3] {
            Out::Bin(b) => {
                let h = Header::parse(b).unwrap();
                assert_eq!((h.kind, h.rendition, h.seq), (Kind::Part, 0, 8));
            }
            _ => panic!("expected the part"),
        }
        assert_eq!(r.viewer_rendition(v), Some(0));
    }

    #[test]
    fn wanted_follows_targets() {
        let mut r = room(true, &[3000, 2000, 1000]);
        assert!(r.wanted().is_empty());
        let a = r.add_viewer(2);
        let b = r.add_viewer(2);
        assert_eq!(r.wanted(), vec![2]);
        r.set_target(b, 0, "wish");
        assert_eq!(r.wanted(), vec![0, 2]);
        assert_eq!(r.counts(), vec![1, 0, 1]);
        r.remove_viewer(a);
        r.remove_viewer(b);
        assert!(r.wanted().is_empty());
    }

    #[test]
    fn ended_room_finishes_viewers() {
        let mut r = room(true, &[1000]);
        r.ingest(0, init(0, 1)).unwrap();
        r.ingest(0, part(0, 1, 0, 1)).unwrap();
        let v = r.add_viewer(0);
        drain(&mut r, v);
        r.end();
        let outs = drain(&mut r, v);
        assert!(matches!(outs.last(), Some(Out::Json(ToViewer::Gone { why: "ended" }))));
        assert!(r.next(v).is_none());
    }

    #[test]
    fn viewers_share_the_same_allocation() {
        let mut r = room(true, &[1000]);
        r.ingest(0, init(0, 1)).unwrap();
        r.ingest(0, part(0, 1, 0, 1)).unwrap();
        let mut ptrs = Vec::new();
        for _ in 0..200 {
            let v = r.add_viewer(0);
            let outs = drain(&mut r, v);
            let last = outs.iter().rev().find_map(|o| if let Out::Bin(b) = o { Some(b.clone()) } else { None }).unwrap();
            ptrs.push((last.as_ptr(), last.len()));
        }
        assert!(ptrs.windows(2).all(|w| w[0] == w[1]));
    }

    #[test]
    fn bad_messages_are_refused() {
        let mut r = room(true, &[1000]);
        assert_eq!(r.ingest(0, Bytes::from_static(b"short")), Err(WireError::Short));
        assert_eq!(r.ingest(0, part(1, 1, 0, 1)), Err(WireError::Rendition));
    }
}
