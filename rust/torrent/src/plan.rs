//! Who is asked for what. No sockets and no disk in here, and the time is given, so it can be tried out by itself.
//!
//! Someone is watching, so what counts is when the next part is there, not how fast everything is:
//! - The part a player waits for is asked of everyone who has it, a block here and a block there, and nobody is given more
//!   of it than they can send in time.
//! - A block that's late is asked for again elsewhere, and whichever comes first counts.
//! - When the player jumps, what was asked for elsewhere is taken back.
//! - After that it's fetched in the order it will be watched. What was skipped isn't fetched.
//!
//! After BloodTorrent (MIT, Ilias Ism) and what erik-kroon's Bloodstream added to it.
use crate::meta::BLOCK;
use std::collections::{HashMap, HashSet, VecDeque};

/// What a player gets first, ahead of where it is.
const URGENT: u64 = 4 << 20;
/// How far ahead of the player it goes.
const AHEAD: u64 = 1 << 30;
/// A block is late after this long, then twice that, and so on.
const LATE: u64 = 400;
const TRIES: u8 = 3;
/// Nothing for this long: whoever that is isn't counted on.
const SILENT: u64 = 6_000;
/// A player that let go may be back at once, somewhere else.
const LINGER: u64 = 15_000;

/// What to tell a peer.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Say { Ask { piece: u32, begin: u32, len: u32 }, Never { piece: u32, begin: u32, len: u32 } }

#[derive(Clone, Copy)]
struct Asked { piece: u32, block: u32 }

/// One peer, as far as this goes.
pub struct Side {
    pub id: u32,
    pub choked: bool,
    /// How many requests it takes at once.
    pub reqq: usize,
    bits: Vec<u8>,
    all: bool,
    asked: VecDeque<Asked>,
    /// Bytes a second, lately. 0: not known yet.
    pub rate: f64,
    got: u64,
    ticked: u64,
    /// When it last sent something, or was first asked again after having nothing to do.
    heard: u64,
    pub silent: bool,
}

impl Side {
    pub fn new(id: u32) -> Side { Side { id, choked: true, reqq: 250, bits: vec![], all: false, asked: VecDeque::new(), rate: 0.0, got: 0, ticked: 0, heard: 0, silent: false } }
    pub fn has(&self, p: u32) -> bool { self.all || self.bits.get(p as usize / 8).is_some_and(|b| b & (0x80 >> (p % 8)) != 0) }
    pub fn has_all(&mut self) { self.all = true; }
    pub fn has_these(&mut self, bits: &[u8]) { self.bits = bits.to_vec(); }
    pub fn has_one(&mut self, p: u32) { let i = p as usize / 8; if i < 1 << 21 { if self.bits.len() <= i { self.bits.resize(i + 1, 0); } self.bits[i] |= 0x80 >> (p % 8); } }
    pub fn waiting(&self) -> usize { self.asked.len() }
    /// How much is asked of it at once: what it sends in half a second.
    fn window(&self) -> usize {
        let most = self.reqq.clamp(1, 256);
        if self.silent { 1 } else if self.rate <= 0.0 { 16.min(most) } else { ((self.rate * 0.5 / f64::from(BLOCK)) as usize).clamp(4.min(most), most) }
    }
    /// How much of what a player waits for it can send in this many seconds.
    fn quick(&self, within: f64) -> usize { if self.silent { 1 } else if self.rate <= 0.0 { 4 } else { ((self.rate * within / f64::from(BLOCK)) as usize).clamp(1, 256) } }
}

#[derive(Clone, Copy, PartialEq)]
enum Is { Free, Asked, Here }

struct Active { buf: Vec<u8>, blocks: Vec<Is>, /// When it's late, if it isn't here.
    due: Vec<u64>, tries: Vec<u8>, free: u32, missing: u32, next: u32, from: Vec<u32> }

#[derive(Clone, Copy)]
struct Reader { piece: u32, last: u32, /// Everything before this is here or asked for.
    lead: u32 }

pub enum Got { Nothing, Stored, /// All of it is here, unchecked, and who it came from.
    Whole(u32, Vec<u8>, Vec<u32>) }

pub struct Plan {
    piece_len: u32,
    total: u64,
    have: Vec<bool>,
    /// Here, and being checked.
    checking: HashSet<u32>,
    active: HashMap<u32, Active>,
    held: u64,
    limit: u64,
    readers: HashMap<u64, Reader>,
    left: Option<(Reader, u64)>,
    urgent: Vec<u32>,
    /// Since when each of those is.
    since: HashMap<u32, u64>,
    /// Pieces that came out wrong from several at once: fetched from one, so it shows who it is.
    solo: HashMap<u32, u32>,
    /// What everyone sends together, in bytes a second.
    pub speed: f64,
}

impl Plan {
    /// `limit`: the most memory for what isn't whole yet.
    pub fn new(piece_len: u32, total: u64, have: Vec<bool>, limit: u64) -> Plan {
        Plan { piece_len, total, have, checking: HashSet::new(), active: HashMap::new(), held: 0, limit, readers: HashMap::new(), left: None, urgent: vec![], since: HashMap::new(), solo: HashMap::new(), speed: 0.0 }
    }
    fn size(&self, p: u32) -> u32 { (self.total - u64::from(p) * u64::from(self.piece_len)).min(self.piece_len.into()) as u32 }
    pub fn have(&self, p: u32) -> bool { self.have.get(p as usize) == Some(&true) }
    fn needs(&self, p: u32) -> bool { !self.have(p) && !self.checking.contains(&p) }
    /// Whether anything is wanted that this peer has.
    pub fn wants(&self, side: &Side) -> bool { self.readers().any(|r| (r.piece..=self.end(&r)).any(|p| !self.have(p) && side.has(p))) }
    pub fn busy(&self) -> bool { self.readers().any(|r| (r.piece..=self.end(&r)).any(|p| !self.have(p))) }
    pub fn watched(&self) -> bool { !self.readers.is_empty() }
    fn readers(&self) -> impl Iterator<Item = Reader> + '_ { self.readers.values().copied().chain(self.left.iter().map(|l| l.0)) }
    fn end(&self, r: &Reader) -> u32 { r.last.min(r.piece.saturating_add((AHEAD / u64::from(self.piece_len)) as u32)) }

    /// A player reads from `piece`, in a file that ends with `last`. True when it's somewhere new: what was asked for before
    /// that isn't wanted first any more.
    pub fn read(&mut self, id: u64, piece: u32, last: u32) -> bool {
        self.left = None;
        let before = self.readers.insert(id, Reader { piece, last, lead: piece });
        if let Some(b) = before.filter(|b| b.piece <= piece && piece <= b.lead) { self.readers.get_mut(&id).unwrap().lead = b.lead.max(piece); }
        self.hurry()
    }

    pub fn gone(&mut self, id: u64, now: u64) {
        if let Some(r) = self.readers.remove(&id) { if self.readers.is_empty() { self.left = Some((r, now + LINGER)); } }
        self.hurry();
    }

    /// Works out what's urgent. True when a piece is that wasn't, and nothing of it is on its way.
    fn hurry(&mut self) -> bool {
        let n = ((URGENT / u64::from(self.piece_len)) as u32).clamp(2, 16);
        let mut lists: Vec<_> = self.readers.values().map(|r| (r.piece..=r.last.min(r.piece + n - 1)).filter(|p| !self.have(*p)).collect::<VecDeque<u32>>()).collect();
        let mut now = Vec::new();
        // Turn by turn, so two players don't starve each other.
        while lists.iter().any(|l| !l.is_empty()) { for l in &mut lists { if let Some(p) = l.pop_front() { if !now.contains(&p) { now.push(p); } } } }
        let new = now.first().is_some_and(|p| self.needs(*p) && !self.urgent.contains(p) && !self.active.contains_key(p));
        self.urgent = now;
        new
    }

    /// Takes back what was asked of a peer that nobody waits for.
    pub fn take_back(&mut self, side: &mut Side, say: &mut Vec<Say>) {
        let asked = std::mem::take(&mut side.asked);
        for a in asked {
            if self.urgent.contains(&a.piece) { side.asked.push_back(a); continue; }
            let begin = a.block * BLOCK;
            say.push(Say::Never { piece: a.piece, begin, len: (self.size(a.piece) - begin).min(BLOCK) });
            self.free(a);
        }
    }

    fn free(&mut self, a: Asked) {
        let Some(x) = self.active.get_mut(&a.piece) else { return };
        let b = a.block as usize;
        if x.blocks[b] != Is::Asked { return; }
        x.blocks[b] = Is::Free;
        x.free += 1;
        x.next = x.next.min(a.block);
        self.back_to(a.piece);
    }

    /// The peer went, or doesn't send any more.
    pub fn release(&mut self, side: &mut Side) {
        for a in std::mem::take(&mut side.asked) { self.free(a); }
        for who in self.solo.values_mut() { if *who == side.id { *who = 0; } }
    }

    pub fn refused(&mut self, side: &mut Side, piece: u32, begin: u32) {
        if let Some(i) = side.asked.iter().position(|a| a.piece == piece && a.block == begin / BLOCK) { let a = side.asked.remove(i).unwrap(); self.free(a); }
    }

    /// Asks a peer for as much as it should have on its way. `late`: also for what others are late with.
    pub fn fill(&mut self, side: &mut Side, now: u64, late: bool, say: &mut Vec<Say>) {
        if side.choked { return; }
        let window = side.window();
        if side.asked.len() >= window { return; }
        if side.asked.is_empty() { side.heard = now; }
        let mut room = window - side.asked.len();
        let urgent = self.urgent.clone();
        let on_it = side.asked.iter().filter(|a| urgent.contains(&a.piece)).count();
        // Everyone together has this much of it to send still, so it takes this long, and a slow one takes what it can in that.
        let left: u64 = urgent.iter().map(|p| if !self.needs(*p) { 0 } else { self.active.get(p).map_or(u64::from(self.size(*p)), |a| u64::from(a.missing) * u64::from(BLOCK)) }).sum();
        let within = if self.speed > 0.0 { (left as f64 / self.speed).clamp(0.25, 8.0) } else { 1.0 };
        let mut quick = side.quick(within).saturating_sub(on_it).min(room);
        self.since.retain(|p, _| urgent.contains(p));
        for p in &urgent {
            self.since.entry(*p).or_insert(now);
            if quick == 0 { break; }
            let n = self.take(side, *p, quick, now, late, true, say);
            quick -= n;
            room -= n;
        }
        let mut ids: Vec<Option<u64>> = self.readers.keys().map(|k| Some(*k)).collect();
        if self.left.is_some() { ids.push(None); }
        for id in ids {
            if room == 0 { return; }
            let Some(r) = (match id { Some(id) => self.readers.get(&id).copied(), None => self.left.map(|l| l.0) }) else { continue };
            // The end of a film has where everything is, and players look there right after the start.
            if r.last > r.piece && self.needs(r.last) { room -= self.take(side, r.last, room, now, late, false, say); }
            let end = self.end(&r);
            // What the others have here before this one could send it isn't for this one.
            let slow = if side.silent { 10.0 } else if side.rate > 0.0 { (side.asked.len() + 1) as f64 * f64::from(BLOCK) / side.rate } else { 0.0 };
            let from = r.piece.saturating_add((slow.min(60.0) * self.speed / f64::from(self.piece_len)) as u32).min(end);
            let (mut p, mut lead, mut gap) = (r.lead.max(from), r.lead, from > r.lead);
            let mut looked = 0;
            while p <= end && room > 0 && looked < 512 {
                let full = !self.needs(p) || self.active.get(&p).is_some_and(|a| a.free == 0);
                if full { if !gap { lead = p + 1; } } else {
                    // Urgent ones that weren't given above are for others.
                    if !self.urgent.contains(&p) { room -= self.take(side, p, room, now, false, false, say); }
                    if self.active.get(&p).is_none_or(|a| a.free > 0) { gap = true; looked += 1; }
                }
                p += 1;
            }
            let keep = |x: &mut Reader| if x.piece == r.piece { x.lead = lead.max(x.piece) };
            match id { Some(id) => { if let Some(x) = self.readers.get_mut(&id) { keep(x) } } None => if let Some(l) = &mut self.left { keep(&mut l.0) } }
        }
    }

    fn take(&mut self, side: &mut Side, p: u32, most: usize, now: u64, late: bool, first: bool, say: &mut Vec<Say>) -> usize {
        if most == 0 || !side.has(p) || !self.needs(p) { return 0; }
        if let Some(who) = self.solo.get_mut(&p) { if *who == 0 { *who = side.id; } else if *who != side.id { return 0; } }
        let size = self.size(p);
        if !self.active.contains_key(&p) {
            if self.held + u64::from(size) > self.limit && !self.make_room(p, first) { return 0; }
            let n = size.div_ceil(BLOCK);
            self.active.insert(p, Active { buf: vec![0; size as usize], blocks: vec![Is::Free; n as usize], due: vec![0; n as usize], tries: vec![0; n as usize], free: n, missing: n, next: 0, from: vec![] });
            self.held += u64::from(size);
        }
        let since = self.since.get(&p).copied().unwrap_or(now);
        let a = self.active.get_mut(&p).unwrap();
        let mut given = 0;
        // One that has a lot to send already isn't late when it takes the time for that.
        let rate = side.rate;
        let due = |waiting: usize, tries: u8| now + (LATE << tries).max(if rate > 0.0 { ((waiting + 1) as f64 * f64::from(BLOCK) * 1500.0 / rate) as u64 + 150 } else { 0 }).min(5_000);
        let mut ask = |a: &mut Active, b: usize| {
            a.blocks[b] = Is::Asked;
            a.due[b] = due(side.asked.len(), 0);
            let begin = b as u32 * BLOCK;
            say.push(Say::Ask { piece: p, begin, len: (size - begin).min(BLOCK) });
            side.asked.push_back(Asked { piece: p, block: b as u32 });
        };
        while given < most && a.free > 0 {
            let Some(b) = (a.next as usize..a.blocks.len()).find(|b| a.blocks[*b] == Is::Free) else { break };
            a.tries[b] = 0;
            a.free -= 1;
            a.next = b as u32 + 1;
            ask(a, b);
            given += 1;
        }
        if late && first && !self.solo.contains_key(&p) {
            let mut again = 0;
            for b in 0..a.blocks.len() {
                if given >= most || again >= 8 { break; }
                if a.blocks[b] != Is::Asked || a.tries[b] >= TRIES || now < a.due[b].min(since + (LATE << a.tries[b])) { continue; }
                if side_has(&side.asked, p, b as u32) { continue; }
                a.tries[b] += 1;
                a.due[b] = due(side.asked.len(), a.tries[b]);
                let begin = b as u32 * BLOCK;
                say.push(Say::Ask { piece: p, begin, len: (size - begin).min(BLOCK) });
                side.asked.push_back(Asked { piece: p, block: b as u32 });
                given += 1;
                again += 1;
            }
        }
        given
    }

    /// Drops a part that isn't whole, to begin `with`: one the players have left behind or are far from, and for what's
    /// waited for (`first`) any that isn't. Of those the one with the least of it here.
    fn make_room(&mut self, with: u32, first: bool) -> bool {
        let near = (self.limit / u64::from(self.piece_len)) as u32;
        let left = |p: u32| !self.readers().any(|r| p == r.last || (r.piece..=r.piece.saturating_add(near)).contains(&p));
        let out = self.active.iter().filter(|(p, _)| !self.urgent.contains(p) && (first || left(**p)))
            .max_by_key(|(p, a)| (left(**p), a.missing as usize * 1000 / a.blocks.len())).map(|(p, _)| *p);
        let Some(p) = out else { return first || self.active.is_empty() };
        let a = self.active.remove(&p).unwrap();
        self.held -= a.buf.len() as u64;
        if p != with { self.back_to(p); }
        true
    }

    /// Something of this piece is to be asked for again.
    fn back_to(&mut self, p: u32) {
        for r in self.readers.values_mut().chain(self.left.iter_mut().map(|l| &mut l.0)) { if p >= r.piece { r.lead = r.lead.min(p); } }
    }

    /// A block came.
    pub fn got(&mut self, side: &mut Side, piece: u32, begin: u32, data: &[u8], now: u64) -> Got {
        side.got += data.len() as u64;
        side.heard = now;
        side.silent = false;
        let block = begin / BLOCK;
        if let Some(i) = side.asked.iter().position(|a| a.piece == piece && a.block == block) { side.asked.remove(i); }
        let Some(a) = self.active.get_mut(&piece) else { return Got::Nothing };
        let (b, from) = (block as usize, begin as usize);
        let len = (a.buf.len().saturating_sub(from)).min(BLOCK as usize);
        // Fetched from one alone: nobody else's counts.
        if begin % BLOCK != 0 || len == 0 || data.len() != len || a.blocks[b] == Is::Here || self.solo.get(&piece).is_some_and(|w| *w != side.id) { return Got::Nothing; }
        a.buf[from..from + len].copy_from_slice(data);
        if a.blocks[b] == Is::Free { a.free -= 1; }
        a.blocks[b] = Is::Here;
        a.missing -= 1;
        if !a.from.contains(&side.id) { a.from.push(side.id); }
        if a.missing > 0 { return Got::Stored; }
        let a = self.active.remove(&piece).unwrap();
        self.held -= a.buf.len() as u64;
        self.checking.insert(piece);
        Got::Whole(piece, a.buf, a.from)
    }

    /// A whole piece was checked. When it's wrong, and it came from one alone: who that is.
    pub fn checked(&mut self, piece: u32, right: bool, from: &[u32]) -> Option<u32> {
        self.checking.remove(&piece);
        if right {
            self.have[piece as usize] = true;
            self.solo.remove(&piece);
            self.hurry();
            return None;
        }
        self.lost(piece);
        if let [one] = from { self.solo.remove(&piece); return Some(*one); }
        self.solo.insert(piece, 0);
        None
    }

    /// A piece that was here isn't, after all.
    pub fn lost(&mut self, piece: u32) {
        self.have[piece as usize] = false;
        self.back_to(piece);
        self.hurry();
    }

    /// Every so often: how fast a peer is, and whether it's still there. True when it went silent just now.
    pub fn tick(&mut self, side: &mut Side, now: u64) -> bool {
        let past = now.saturating_sub(side.ticked);
        if past >= 250 {
            if side.ticked > 0 && (side.got > 0 || !side.asked.is_empty()) {
                let rate = side.got as f64 * 1000.0 / past as f64;
                side.rate = if side.rate <= 0.0 { rate } else { side.rate * 0.7 + rate * 0.3 };
            }
            side.got = 0;
            side.ticked = now;
        }
        if self.left.is_some_and(|l| now > l.1) { self.left = None; }
        if side.silent || side.asked.is_empty() || now < side.heard + SILENT { return false; }
        side.silent = true;
        self.release(side);
        true
    }
}

fn side_has(asked: &VecDeque<Asked>, piece: u32, block: u32) -> bool { asked.iter().any(|a| a.piece == piece && a.block == block) }

#[cfg(test)]
mod tests {
    use super::*;
    const MB: u32 = 1 << 20;

    fn side(id: u32, rate: f64) -> Side { let mut s = Side::new(id); s.choked = false; s.rate = rate; s.has_all(); s }
    fn plan(pieces: usize) -> Plan { Plan::new(MB, pieces as u64 * u64::from(MB), vec![false; pieces], 64 << 20) }
    fn fill(p: &mut Plan, s: &mut Side, now: u64, late: bool) -> Vec<Say> { let mut say = vec![]; p.fill(s, now, late, &mut say); say }
    fn asked(say: &[Say]) -> Vec<(u32, u32)> { say.iter().filter_map(|s| if let Say::Ask { piece, begin, .. } = s { Some((*piece, begin / BLOCK)) } else { None }).collect() }

    #[test]
    fn everyone_sends_a_bit_of_whats_waited_for() {
        let mut p = plan(100);
        assert!(p.read(1, 40, 99), "somewhere new");
        let (mut quick, mut slow) = (side(1, 8e6), side(2, 60e3));
        p.speed = 8.06e6;
        let (a, b) = (asked(&fill(&mut p, &mut quick, 1, false)), asked(&fill(&mut p, &mut slow, 1, false)));
        assert_eq!(a[0], (40, 0));
        assert!(a.iter().filter(|x| x.0 < 44).count() > 200, "the quick one has nearly all of it");
        assert!(b.iter().filter(|x| x.0 < 44).count() <= 2, "the slow one what it can send in time: {b:?}");
        assert!(a.iter().all(|x| !b.contains(x)), "nothing twice");
        assert!(a.iter().chain(&b).all(|x| x.0 >= 40), "nothing that was skipped");
    }

    #[test]
    fn whats_late_is_asked_for_elsewhere_and_a_jump_takes_back_the_rest() {
        let mut p = plan(100);
        p.read(1, 0, 99);
        let (mut a, mut b) = (side(1, 0.0), side(2, 0.0));
        let first = asked(&fill(&mut p, &mut a, 1000, false));
        assert!(asked(&fill(&mut p, &mut b, 1100, true)).iter().all(|x| !first.contains(x)));
        p.release(&mut b);
        // What nobody was asked for comes first, and then that.
        b.rate = 8e6;
        let again = asked(&fill(&mut p, &mut b, 1000 + LATE, true));
        assert!(again.contains(&first[0]), "late: {again:?}");
        // Whichever comes first counts, and the other is nothing.
        let block = vec![7; BLOCK as usize];
        assert!(matches!(p.got(&mut b, 0, 0, &block, 1500), Got::Stored));
        assert!(matches!(p.got(&mut a, 0, 0, &block, 1500), Got::Nothing));

        assert!(p.read(1, 70, 99));
        let mut say = vec![];
        let had = a.waiting();
        p.take_back(&mut a, &mut say);
        assert!(had > 0 && a.waiting() == 0 && say.len() == had && say.iter().all(|s| matches!(s, Say::Never { .. })));
        assert_eq!(asked(&fill(&mut p, &mut a, 1600, false))[0].0, 70);
        // Going on to the next piece is no jump.
        assert!(!p.read(1, 71, 99));
    }

    #[test]
    fn a_wrong_piece_shows_who_lies() {
        let mut p = plan(3);
        p.read(1, 0, 0);
        let (mut a, mut b) = (side(1, 9e6), side(2, 9e6));
        let bad = vec![1; BLOCK as usize];
        let mut whole = None;
        for b0 in 0..MB / BLOCK { let who = if b0 % 2 == 0 { &mut a } else { &mut b }; fill(&mut p, who, 1, false); if let Got::Whole(piece, _, from) = p.got(who, 0, b0 * BLOCK, &bad, 2) { whole = Some((piece, from)); } }
        let (piece, from) = whole.unwrap();
        assert_eq!((piece, from.len()), (0, 2));
        assert_eq!(p.checked(0, false, &from), None, "it could be either");
        p.release(&mut a);
        p.release(&mut b);
        assert!(asked(&fill(&mut p, &mut a, 3, false)).iter().any(|x| x.0 == 0));
        assert!(asked(&fill(&mut p, &mut b, 3, true)).iter().all(|x| x.0 != 0), "from one alone now");
        for b0 in 0..MB / BLOCK { if let Got::Whole(_, _, from) = p.got(&mut a, 0, b0 * BLOCK, &bad, 4) { assert_eq!(p.checked(0, false, &from), Some(1), "that one"); } }
    }

    #[test]
    fn memory_has_a_limit() {
        let mut p = Plan::new(MB, 200 << 20, vec![false; 200], 8 << 20);
        p.read(1, 0, 199);
        let mut all: Vec<Side> = (0..40).map(|i| side(i, 20e6)).collect();
        p.speed = 800e6;
        for (n, at) in [0, 90, 20, 150].into_iter().enumerate() {
            p.read(1, at, 199);
            for s in &mut all { p.take_back(s, &mut vec![]); fill(&mut p, s, n as u64 + 1, true); }
            assert!(p.held <= 9 << 20, "{} MB", p.held >> 20);
            assert!(p.active.contains_key(&at), "what's waited for has its place");
        }
    }
}
