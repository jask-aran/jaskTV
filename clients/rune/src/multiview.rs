//! The app's Multiview session: several streams at once, their rectangles on screen and which one has the sound.
//! The session lives in memory only; core keeps the matching in-memory claims (rust/core/src/multiview.rs), and the
//! app asks it before opening anything. Nothing here starts a backend: J8 opens accepted panes through `backend`.
//!
//! Full screen, sound, the chosen pane, swap and Back are one state, with these rules:
//! - Exactly one pane is chosen and audible, at the user's volume; every other pane is muted first.
//! - Full screen shows one pane and that pane is the chosen one for as long as it is open (`full == Some(chosen)`).
//!   `full(n)` while already full moves full screen to `n`; the state kept for Back stays the one from before the first.
//! - While full screen is open `choose`, `swap` and `set_layout` change nothing the user can see or hear, so they only
//!   record: `choose` and `swap` are ignored, `set_layout` is kept for Back.
//! - Back restores the layout, the order of the panes and the chosen pane (by id) from before full screen opened.
//! - Closing a pane keeps all of the above: closing the full pane ends full screen as Back would; closing another keeps
//!   the full pane full, chosen and audible.
//!
//! A claim reply that has been overtaken (another claim or an end was asked since) opens nothing, and a pane that is
//! playing already is never opened again; see `net::Link`.

use serde::Deserialize;

use crate::{backend, prefs, Playing};

/// Focus: one big chosen pane and the rest in a strip. Grid: even cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Arrangement {
    #[default]
    Focus,
    Grid,
}

/// How one pane is doing. `Failed` carries the engine's words; `Unsupported` is this device's decoder refusing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneState {
    Opening,
    Playing,
    Failed(String),
    Unsupported,
}

/// One stream in a Multiview session.
pub struct Pane {
    pub id: String,
    pub item: Playing,
    pub video: Box<dyn backend::Backend>,
    pub state: PaneState,
}

/// What full screen was before it opened: the chosen pane is kept by id, so a swap during full screen cannot make
/// Back restore whichever pane happened to land in its old index.
struct BeforeFull {
    layout: Arrangement,
    chosen: String,
    index: usize,
}

/// One Multiview session: its panes, the audible chosen one, the arrangement, and pane full screen when one is open.
pub struct Multiview {
    pub session: String,
    pub panes: Vec<Pane>,
    pub chosen: usize,
    pub layout: Arrangement,
    pub full: Option<usize>,
    pub note: Option<String>,
    /// Layout and chosen pane before full screen, restored by `back`.
    before_full: Option<BeforeFull>,
    /// The user's volume; chosen panes hear it, every other pane gets zero.
    volume: f32,
    /// This device's cap (2 on a phone, 4 otherwise), fixed for the session.
    phone: bool,
    /// This session's line to core: its claims, ends and their order. Pass it to the `net` calls.
    pub link: net::Link,
}

/// A phone holds two streams, anything else four.
pub fn max_panes(phone: bool) -> usize { if phone { 2 } else { 4 } }

/// A rectangle for each pane slot, `[x, y, w, h]` in the frame, with no overlap. Every rectangle covers the frame with
/// the other pane slots, except a three-pane Grid: it is an even 2×2 with its bottom-right cell left empty.
/// Slot 0 is the big one in Focus; `Multiview::placed` maps these to panes.
pub fn rects(layout: Arrangement, n: usize, phone: bool, w: f32, h: f32) -> Vec<[f32; 4]> {
    if n == 0 { return Vec::new(); }
    let (w, h) = (w.max(0.0), h.max(0.0));
    if n == 1 { return vec![[0.0, 0.0, w, h]]; }
    // A phone holds at most two panes: stacked upright and side by side on its side, whichever arrangement.
    if phone && n <= 2 { return split(n, w >= h, w, h); }
    match layout {
        Arrangement::Focus if !phone => {
            // Wide: big on the left, strip on the right. Tall: big on top, strip along the bottom.
            if w >= h { focus_strip(n, true, w, h) } else { focus_strip(n, false, w, h) }
        }
        Arrangement::Focus => grid(n, w, h),
        Arrangement::Grid => grid(n, w, h),
    }
}

/// Even cells as the design lays them out: 2 is a row, 3 is the first three cells of a 2×2, 4 is 2×2.
fn grid(n: usize, w: f32, h: f32) -> Vec<[f32; 4]> {
    match n {
        1 => vec![[0.0, 0.0, w, h]],
        2 => split(2, true, w, h),
        3 | 4 => {
            let ((x, right), (y, bottom)) = (edge(w, 1, 2), edge(h, 1, 2));
            let cells = [[0.0, 0.0, x, y], [x, 0.0, right, y], [0.0, y, x, bottom], [x, y, right, bottom]];
            cells[..n.min(4)].to_vec()
        }
        _ => split(n, true, w, h),
    }
}

/// Focus: slot 0 fills all but a quarter of the wide/tall axis, the rest share a strip in the remaining quarter.
fn focus_strip(n: usize, right: bool, w: f32, h: f32) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity(n);
    if right {
        let big = w * 0.75;
        let strip = w - big;
        out.push([0.0, 0.0, big, h]);
        for i in 0..n - 1 {
            let (y, yh) = edge(h, i, n - 1);
            out.push([big, y, strip, yh]);
        }
    } else {
        let big = h * 0.75;
        let strip = h - big;
        out.push([0.0, 0.0, w, big]);
        for i in 0..n - 1 {
            let (x, xw) = edge(w, i, n - 1);
            out.push([x, big, xw, strip]);
        }
    }
    out
}

/// Split `n` cells evenly, as columns or rows; phone orientation picks the axis.
fn split(n: usize, columns: bool, w: f32, h: f32) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if columns {
            let (x, xw) = edge(w, i, n);
            out.push([x, 0.0, xw, h]);
        } else {
            let (y, yh) = edge(h, i, n);
            out.push([0.0, y, w, yh]);
        }
    }
    out
}

/// One span of `total` split into `parts`, with the last edge taken as the end so rounding leaves no gap.
fn edge(total: f32, at: usize, parts: usize) -> (f32, f32) {
    let a = if at == 0 { 0.0 } else { total * at as f32 / parts as f32 };
    let b = if at + 1 >= parts { total } else { total * (at + 1) as f32 / parts as f32 };
    (a, (b - a).max(0.0))
}

impl Multiview {
    /// A new Focus session for this device's layout: a phone caps it at two panes, anything else at four.
    pub fn new(session: String) -> Multiview { Self::new_for(session, crate::ui::phone_layout()) }

    /// A new Focus session with the phone or full four-pane cap chosen explicitly, for tests and callers that know it.
    pub fn new_for(session: String, phone: bool) -> Multiview {
        Multiview { session, panes: Vec::new(), chosen: 0, layout: Arrangement::Focus, full: None, note: None, before_full: None, volume: 1.0, phone, link: net::Link::new() }
    }

    /// Whether this device has room for another pane. Check before claiming or opening one.
    pub fn has_room(&self) -> bool { self.panes.len() < max_panes(self.phone) }

    /// Adds a pane if this device has room; a phone refuses a third and anything refuses a fifth, without touching it.
    pub fn add(&mut self, pane: Pane) {
        if !self.has_room() { return; }
        self.panes.push(pane);
        if self.panes.len() == 1 { self.chosen = 0; }
        self.apply_sound();
    }

    /// Makes pane `n` the audible one. Out-of-range is ignored, and so is any choice during full screen, which keeps
    /// the sound on the pane in view.
    pub fn choose(&mut self, n: usize) {
        if n >= self.panes.len() || self.full.is_some() { return; }
        self.chosen = n;
        self.apply_sound();
    }

    /// Sets the user's volume on the chosen pane (and zero on the rest).
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = if volume.is_finite() { volume.max(0.0) } else { 1.0 };
        // The rest were muted when the chosen pane changed; a dragging slider need only tell it.
        if let Some(p) = self.panes.get(self.chosen) { p.video.set_audible(true, self.volume); } else { self.apply_sound(); }
    }

    /// Swaps the focused pane `n` with the chosen/big slot. The chosen slot keeps the sound and now holds pane `n`.
    /// Ignored during full screen, so Back finds the panes in the order it left them.
    pub fn swap(&mut self, n: usize) {
        if n >= self.panes.len() || self.chosen >= self.panes.len() || n == self.chosen || self.full.is_some() { return; }
        self.panes.swap(n, self.chosen);
        self.apply_sound();
    }

    /// During full screen the new layout waits for Back.
    pub fn set_layout(&mut self, layout: Arrangement) {
        self.layout = layout;
        if let Some(b) = &mut self.before_full { b.layout = layout; }
    }

    /// Full screen of pane `n`: it fills the window, becomes chosen, and the others stay behind muted.
    pub fn full(&mut self, n: usize) {
        if n >= self.panes.len() { return; }
        if self.full.is_none() {
            let chosen = self.panes.get(self.chosen).map_or_else(String::new, |p| p.id.clone());
            self.before_full = Some(BeforeFull { layout: self.layout, chosen, index: self.chosen });
        }
        self.full = Some(n);
        self.chosen = n;
        self.apply_sound();
    }

    /// Leaves pane full screen at the exact previous layout and chosen pane, true when it did; false means Back leaves
    /// Multiview altogether.
    pub fn back(&mut self) -> bool {
        if self.full.take().is_none() { return false; }
        if let Some(b) = self.before_full.take() {
            self.layout = b.layout;
            if !self.panes.is_empty() {
                self.chosen = self.panes.iter().position(|p| p.id == b.chosen).unwrap_or_else(|| b.index.min(self.panes.len() - 1));
            }
        }
        self.apply_sound();
        true
    }

    /// Closes pane `n`; true when that was the last one, so the caller leaves Multiview for the single player.
    /// Out-of-range is ignored without a panic.
    pub fn close(&mut self, n: usize) -> bool {
        if n >= self.panes.len() { return false; }
        let closed = self.panes[n].id.clone();
        let full_id = self.full.and_then(|f| self.panes.get(f)).map(|p| p.id.clone());
        self.panes.remove(n);
        if self.panes.is_empty() {
            (self.chosen, self.full, self.before_full) = (0, None, None);
            return true;
        }
        if n < self.chosen {
            self.chosen -= 1;
        } else if self.chosen >= self.panes.len() {
            self.chosen = self.panes.len() - 1;
        }
        if let Some(b) = &mut self.before_full {
            if n < b.index { b.index -= 1; }
            b.index = b.index.min(self.panes.len() - 1);
        }
        if let Some(fid) = full_id {
            if fid == closed {
                self.full = None;
                if let Some(b) = self.before_full.take() {
                    self.layout = b.layout;
                    self.chosen = self.panes.iter().position(|p| p.id == b.chosen)
                        .unwrap_or_else(|| b.index.min(self.panes.len() - 1));
                }
            } else {
                self.full = self.panes.iter().position(|p| p.id == fid);
                if let Some(f) = self.full { self.chosen = f; }
            }
        } else {
            self.full = None;
            self.before_full = None;
        }
        self.apply_sound();
        false
    }

    /// One rectangle per pane in pane order. Focus puts the pre-full chosen pane in the big slot; full screen fills the
    /// frame for the full pane and leaves the others on their previous rectangles underneath.
    pub fn placed(&self, phone: bool, w: f32, h: f32) -> Vec<[f32; 4]> {
        let n = self.panes.len();
        if n == 0 { return Vec::new(); }
        let slots = rects(self.layout, n, phone, w, h);
        let mut out = vec![[0.0; 4]; n];
        let base_chosen = if self.full.is_some() {
            self.before_full.as_ref().and_then(|b| self.panes.iter().position(|p| p.id == b.chosen)).unwrap_or(self.chosen)
        } else { self.chosen };
        if self.layout == Arrangement::Focus && !phone && n > 1 {
            let c = base_chosen.min(n - 1);
            out[c] = slots[0];
            let mut k = 1;
            for i in 0..n {
                if i != c { out[i] = slots[k]; k += 1; }
            }
        } else {
            out.copy_from_slice(&slots[..n]);
        }
        if let Some(f) = self.full.filter(|f| *f < n) { out[f] = [0.0, 0.0, w, h]; }
        out
    }

    /// Mute every outgoing pane before unmuting the chosen one, so there is never a moment with two sounds.
    fn apply_sound(&self) {
        let (chosen, volume) = (self.chosen, self.volume);
        for (i, p) in self.panes.iter().enumerate() {
            if i != chosen { p.video.set_audible(false, 0.0); }
        }
        if let Some(p) = self.panes.get(chosen) { p.video.set_audible(true, volume); }
    }
}

/// A low-memory TV's whole Multiview playback-cache allowance, in MB: four panes share it whatever the single-film
/// setting says, leaving the rest of a Fire TV's memory for decoders and rendering.
pub const TV_MULTIVIEW_MB: u32 = 128;
/// The same over mobile data, where stopping early has not paid for minutes never watched.
pub const TV_MULTIVIEW_MOBILE_MB: u32 = 96;

/// The total playback memory a Multiview session may share, in MB for (non-mobile, mobile data): the device's
/// configured setting, capped on a low-memory TV. Every pane takes an equal share of this.
pub fn multiview_total(prefs: &prefs::Prefs, tv: bool) -> (u32, u32) {
    let base = prefs.memory_split.unwrap_or_else(|| (prefs.film_memory(false), prefs.film_memory(true)));
    if tv { (base.0.min(TV_MULTIVIEW_MB), base.1.min(TV_MULTIVIEW_MOBILE_MB)) } else { base }
}

/// One of `panes` equal shares of the session's total playback memory, in MB for (non-mobile, mobile data).
pub fn pane_memory(prefs: &prefs::Prefs, panes: usize, tv: bool) -> (u32, u32) {
    let (wifi, mobile) = multiview_total(prefs, tv);
    let n = panes.max(1) as u32;
    (wifi / n, mobile / n)
}

/// Prefs for one of `panes` streams: film memory is shared between them and each network's budget is divided
/// separately. The exact per-pane share goes in `memory_split`, so shares below the Settings minimum work too.
/// `tv` applies the separate low-memory TV total; all panes must be rebalanced whenever the pane count changes.
pub fn pane_prefs(prefs: &prefs::Prefs, panes: usize, tv: bool) -> prefs::Prefs {
    let mut p = prefs.clone();
    if panes <= 1 && !tv { return p; }
    p.memory_split = Some(pane_memory(prefs, panes, tv));
    p
}

/// A pane the app proposes to core before opening anything: its id and what it wants to play.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proposed {
    pub id: String,
    pub item: Playing,
}

impl Proposed {
    pub fn new(id: impl Into<String>, item: Playing) -> Proposed { Proposed { id: id.into(), item } }
}

/// The wire shapes of `/api/multiview`; the server clamps `max` to 1..4.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Capacity {
    pub panes: usize,
    pub device_max: usize,
    pub limits: Vec<Limit>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Limit {
    pub name: String,
    pub allowed: usize,
    pub used: usize,
}

/// The answer to claiming a set of panes: accepted ones may open, rejected ones never do.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Claimed {
    #[serde(rename = "accept")]
    pub accepted: Vec<Accepted>,
    #[serde(rename = "reject")]
    pub rejected: Vec<Rejected>,
    pub limits: Vec<Limit>,
    pub panes: usize,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Accepted {
    pub id: String,
    pub k: String,
    pub source: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Rejected {
    pub id: String,
    pub why: String,
    pub holder: Option<crate::in_use::Holder>,
}

impl Claimed {
    /// Whether pane `id` was accepted with media key `k`: only that may open a backend.
    pub fn accepts(&self, id: &str, k: &str) -> bool { self.accepted.iter().any(|a| a.id == id && a.k == k) }

    /// Why pane `id` was refused, when it was.
    pub fn rejection(&self, id: &str) -> Option<&Rejected> { self.rejected.iter().find(|r| r.id == id) }
}

/// Hands each proposed pane that the answer accepted with the same id and media key to `open`, and returns the ids
/// opened. A rejected, missing or key-mismatched proposal never reaches the opener, nor does one in `running` (same id
/// and key): a pane that plays already is not opened again.
pub fn open_accepted(proposed: &[Proposed], running: &[Proposed], claimed: &Claimed, mut open: impl FnMut(&Proposed, &Accepted)) -> Vec<String> {
    let mut opened = Vec::new();
    for p in proposed {
        if running.iter().any(|r| r.id == p.id && r.item.media_key == p.item.media_key) { continue; }
        if let Some(a) = claimed.accepted.iter().find(|a| a.id == p.id && a.k == p.item.media_key) {
            open(p, a);
            opened.push(p.id.clone());
        }
    }
    opened
}

/// Core's Multiview endpoints. Claims only reserve capacity: opening still goes through `/api/direct` as one stream.
pub mod net {
    use super::*;
    use rune::{AppHandle, Tx};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex, MutexGuard};

    pub(super) type Job = Box<dyn FnOnce() + Send>;

    /// Writes run one at a time in the order asked, so a delayed removal or end cannot be overtaken on the wire.
    pub(super) struct Sequence { queue: VecDeque<Job>, busy: bool }

    impl Sequence {
        pub(super) const fn new() -> Sequence { Sequence { queue: VecDeque::new(), busy: false } }

        /// Queues `job`; returns it when it may start now.
        pub(super) fn push(&mut self, job: Job) -> Option<Job> {
            self.queue.push_back(job);
            if self.busy { None } else { self.busy = true; self.queue.pop_front() }
        }

        /// Marks the running job finished; returns the next one to start, if any.
        pub(super) fn finish(&mut self) -> Option<Job> {
            if let Some(next) = self.queue.pop_front() { Some(next) } else { self.busy = false; None }
        }
    }

    struct Chain { writes: Sequence, asked: u64 }

    /// One Multiview session's line to core, kept in `Multiview::link` so a closed window takes it along. Every claim
    /// and end is numbered when asked. The writes go out one after another, each started when the one before has its
    /// answer on the network side (never when the UI has handled it), and an answer is acted on only while its number
    /// is still the latest asked.
    #[derive(Clone)]
    pub struct Link(Arc<Mutex<Chain>>);

    impl Default for Link { fn default() -> Link { Link::new() } }

    impl Link {
        pub fn new() -> Link { Link(Arc::new(Mutex::new(Chain { writes: Sequence::new(), asked: 0 }))) }

        fn lock(&self) -> MutexGuard<'_, Chain> { self.0.lock().unwrap_or_else(|e| e.into_inner()) }

        /// Numbers a new request; every earlier one is overtaken.
        pub(super) fn ask(&self) -> u64 {
            let mut c = self.lock();
            c.asked += 1;
            c.asked
        }

        /// Whether request `n` is still the newest asked.
        pub(super) fn is_latest(&self, n: u64) -> bool { self.lock().asked == n }

        /// Starts `job` now, or after every write before it has finished.
        pub(super) fn submit(&self, job: Job) {
            let next = self.lock().writes.push(job);
            if let Some(job) = next { job(); }
        }

        /// The running write has its answer: starts the next.
        pub(super) fn finished(&self) {
            let next = self.lock().writes.finish();
            if let Some(job) = next { job(); }
        }

        /// The panes that reply `claimed` to request `n` lets open: none when `n` is overtaken, else the proposed panes
        /// it accepted that are not already in `running`.
        pub(super) fn plan(&self, n: u64, proposed: &[Proposed], running: &[Proposed], claimed: &Claimed) -> Vec<(Proposed, Accepted)> {
            let mut out = Vec::new();
            if self.is_latest(n) { open_accepted(proposed, running, claimed, |p, a| out.push((p.clone(), a.clone()))); }
            out
        }
    }

    pub(super) type Done = Box<dyn FnOnce(Result<serde_json::Value, String>) + Send>;

    /// How a body is sent; tests put their own in place of the network.
    pub(super) type Post = fn(&str, String, Done);

    fn send(path: &str, body: String, done: Done) { crate::net::post_net(path, body, done); }

    /// Sends one ordered POST; `deliver` gets the answer on the network side, then the next write starts.
    pub(super) fn ordered(link: &Link, post: Post, path: &'static str, body: String,
        deliver: impl FnOnce(Result<serde_json::Value, String>) + Send + 'static) {
        let l = link.clone();
        link.submit(Box::new(move || post(path, body, Box::new(move |result| { deliver(result); l.finished(); }))));
    }

    fn decoded(result: Result<serde_json::Value, String>) -> Result<Claimed, String> {
        result.and_then(|v| serde_json::from_value::<Claimed>(v).map_err(|e| e.to_string()))
    }

    /// GET `/api/multiview?max=N`; reads cached accounts and local rows, asking no provider.
    pub fn capacity(handle: &AppHandle<crate::State>, max: usize,
        apply: impl FnOnce(&mut crate::State, Result<Capacity, String>, &mut Tx) + Send + 'static) {
        let max = max.clamp(1, max_panes(false));
        crate::net::get(handle, &format!("/api/multiview?max={max}"), apply);
    }

    /// POST `/api/multiview` with the proposed panes, ordered across changes. `apply` gets the decoded answer on the
    /// UI thread, and is not called when another claim or an end has been asked since.
    pub fn claim(handle: &AppHandle<crate::State>, link: &Link, max: usize, session: &str, chosen: Option<&str>, proposed: &[Proposed],
        apply: impl FnOnce(&mut crate::State, Result<Claimed, String>, &mut Tx) + Send + 'static) {
        let body = claim_body(session, max, chosen, proposed);
        let (n, l, h) = (link.ask(), link.clone(), handle.clone());
        ordered(link, send, "/api/multiview", body, move |result| h.update(move |s, tx| {
            s.enter();
            if l.is_latest(n) { apply(s, decoded(result), tx); }
        }));
    }

    /// POST `/api/multiview` with the whole proposed set (what `running` plays plus what is new), then call `open` for
    /// each pane the answer accepted with its same id and media key that is not already in `running`. An overtaken reply
    /// opens nothing and does not call `apply`.
    pub fn claim_open(handle: &AppHandle<crate::State>, link: &Link, max: usize, session: &str, chosen: Option<&str>,
        proposed: Vec<Proposed>, running: Vec<Proposed>,
        mut open: impl FnMut(&mut crate::State, &Proposed, &Accepted) + Send + 'static,
        apply: impl FnOnce(&mut crate::State, Result<Claimed, String>, &mut Tx) + Send + 'static) {
        let body = claim_body(session, max, chosen, &proposed);
        let (n, l, h) = (link.ask(), link.clone(), handle.clone());
        ordered(link, send, "/api/multiview", body, move |result| h.update(move |s, tx| {
            s.enter();
            if !l.is_latest(n) { return; }
            let result = decoded(result);
            if let Ok(c) = &result { for (p, a) in l.plan(n, &proposed, &running, c) { open(s, &p, &a); } }
            apply(s, result, tx);
        }));
    }

    /// POST `/api/multiview/end`: release this session's claims. It goes out after every earlier write has its answer,
    /// from the network side, so it still goes when the window closes first. Any claim reply still to come is overtaken.
    pub fn end(link: &Link, session: &str) { end_via(link, session, send); }

    pub(super) fn end_via(link: &Link, session: &str, post: Post) {
        link.ask();
        ordered(link, post, "/api/multiview/end", end_body(session), |_| {});
    }

    /// The POST body for proposed panes. `chosen` is the chosen pane's id, null when there is none.
    pub fn claim_body(session: &str, max: usize, chosen: Option<&str>, proposed: &[Proposed]) -> String {
        let panes: Vec<serde_json::Value> = proposed.iter().map(|p| {
            let live = p.item.media_key.starts_with("live|");
            serde_json::json!({
                "id": p.id,
                "k": p.item.media_key,
                "title": p.item.title,
                "detail": p.item.subtitle.clone().unwrap_or_default(),
                "live": live,
                "kind": if live { "live" } else if p.item.show { "show" } else { "film" },
            })
        }).collect();
        serde_json::json!({ "session": session, "max": max.clamp(1, max_panes(false)), "chosen": chosen, "panes": panes }).to_string()
    }

    /// The POST body for ending `session`.
    pub fn end_body(session: &str) -> String { serde_json::json!({ "session": session }).to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use rune::NativeSurface;

    type Log = Arc<Mutex<Vec<(String, bool, f32)>>>;

    /// Backend that appends every `set_audible` call to the shared log and does nothing else.
    struct Probe { surface: NativeSurface, id: String, log: Log }
    impl backend::Backend for Probe {
        fn surface(&self) -> &NativeSurface { &self.surface }
        fn set_audible(&self, on: bool, volume: f32) { self.log.lock().unwrap().push((self.id.clone(), on, volume)); }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { false }
        fn time(&self) -> f64 { 0.0 }
        fn duration(&self) -> f64 { 0.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, _: bool) {}
        fn seek(&self, _: f64) {}
        fn set_speed(&self, _: f64) {}
        fn set_volume(&self, _: f32) {}
        fn tracks(&self) -> Arc<[backend::Track]> { Arc::from([]) }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _: i32) {}
        fn subtitle_track(&self) -> i32 { -1 }
        fn select_subtitle(&self, _: i32) {}
        fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
        fn set_subtitles(&self, _: crate::subs::How) {}
        fn badge(&self) -> Option<String> { None }
        fn reading(&self) -> Option<backend::Reading> { None }
        fn facts(&self, _: f64) -> Vec<(&'static str, String)> { Vec::new() }
    }

    fn pane_with(id: &str, log: &Log) -> Pane {
        let item = Playing { title: id.into(), media_key: format!("live|u|{id}"), ..Default::default() };
        Pane { id: id.into(), item, video: Box::new(Probe { surface: NativeSurface::new(), id: id.into(), log: log.clone() }), state: PaneState::Opening }
    }

    fn session(ids: &[&str]) -> (Multiview, Log) {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let mut m = Multiview::new_for("s1".into(), false);
        for id in ids { m.add(pane_with(id, &log)); }
        (m, log)
    }

    fn clear(log: &Log) { log.lock().unwrap().clear(); }

    fn last(log: &Log, id: &str) -> Option<(bool, f32)> {
        log.lock().unwrap().iter().rev().find(|e| e.0 == id).map(|e| (e.1, e.2))
    }

    fn pos(log: &Log, id: &str, on: bool) -> usize {
        let events = log.lock().unwrap();
        events.iter().position(|e| e.0 == id && e.1 == on).unwrap_or_else(|| panic!("no {id}={on} in {events:?}"))
    }

    fn near(a: f32, b: f32) -> bool { (a - b).abs() <= 1.0 }

    /// Every rectangle is inside the frame, no two overlap, and their areas add up to the whole frame.
    fn covers(rs: &[[f32; 4]], w: f32, h: f32) {
        assert!(!rs.is_empty());
        for [x, y, rw, rh] in rs {
            assert!(*x >= -1e-3 && *y >= -1e-3 && x + rw <= w + 1.0 && y + rh <= h + 1.0, "out of frame: {:?}", [x, y, rw, rh]);
            assert!(*rw > 0.0 && *rh > 0.0);
        }
        for i in 0..rs.len() {
            for j in i + 1..rs.len() {
                let ox = (rs[i][0] + rs[i][2]).min(rs[j][0] + rs[j][2]) - rs[i][0].max(rs[j][0]);
                let oy = (rs[i][1] + rs[i][3]).min(rs[j][1] + rs[j][3]) - rs[i][1].max(rs[j][1]);
                assert!(ox <= 0.05 || oy <= 0.05, "overlap between {} and {}", i, j);
            }
        }
        let area: f32 = rs.iter().map(|r| r[2] * r[3]).sum();
        assert!(near(area, w * h), "area {} != {}", area, w * h);
    }

    #[test]
    fn rects_cover_the_frame_without_overlap_and_three_pane_grid_leaves_one_empty_cell() {
        for n in 1..=4 {
            for layout in [Arrangement::Focus, Arrangement::Grid] {
                for (phone, w, h) in [(false, 1920.0, 1080.0), (false, 1080.0, 1920.0), (true, 390.0, 844.0), (true, 844.0, 390.0)] {
                    if phone && n > 2 { continue; }
                    let rs = rects(layout, n, phone, w, h);
                    assert_eq!(rs.len(), n);
                    if layout == Arrangement::Grid && !phone && n == 3 {
                        let mut all = rs.clone();
                        all.push([w / 2.0, h / 2.0, w - w / 2.0, h - h / 2.0]);
                        covers(&all, w, h);
                        assert!(rs.iter().all(|r| near(r[2] * r[3], rs[0][2] * rs[0][3])), "every pane has one cell");
                    } else {
                        covers(&rs, w, h);
                    }
                }
            }
        }
        // Three-pane Grid at 1920×1080: three 960×540 cells and the fourth left as the empty tile.
        let g = rects(Arrangement::Grid, 3, false, 1920.0, 1080.0);
        assert!(g.iter().all(|r| near(r[2], 960.0) && near(r[3], 540.0)));
        let mut all = g;
        all.push([960.0, 540.0, 960.0, 540.0]);
        covers(&all, 1920.0, 1080.0);
        for layout in [Arrangement::Focus, Arrangement::Grid] {
            let upright = rects(layout, 2, true, 390.0, 844.0);
            assert!(upright[0][2] == 390.0 && upright[1][1] > 0.0, "stacked upright");
            let sideways = rects(layout, 2, true, 844.0, 390.0);
            assert!(sideways[0][3] == 390.0 && sideways[1][0] > 0.0, "side by side on its side");
        }
    }

    #[test]
    fn choose_mutes_all_but_one_and_keeps_the_users_volume() {
        let (mut m, log) = session(&["a", "b", "c"]);
        clear(&log);
        m.set_volume(0.6);
        clear(&log);
        m.choose(1);
        assert_eq!(m.chosen, 1);
        assert_eq!(last(&log, "a"), Some((false, 0.0)));
        assert_eq!(last(&log, "b"), Some((true, 0.6)));
        assert_eq!(last(&log, "c"), Some((false, 0.0)));
        m.choose(99);
        assert_eq!(m.chosen, 1, "out of range is ignored");
    }

    #[test]
    fn turning_the_volume_only_tells_the_chosen_pane() {
        let (mut m, log) = session(&["a", "b", "c"]);
        m.choose(1);
        clear(&log);
        for _ in 0..60 { m.set_volume(0.5); }
        let events = log.lock().unwrap();
        assert_eq!(events.len(), 60, "a volume change re-muted every other pane");
        assert!(events.iter().all(|e| e.0 == "b" && e.1 && e.2 == 0.5), "{events:?}");
    }

    #[test]
    fn swap_exchanges_the_focused_pane_with_the_chosen_slot_and_the_sound_follows_it() {
        let (mut m, log) = session(&["a", "b", "c"]);
        m.choose(0);
        clear(&log);
        m.swap(2);
        assert_eq!(m.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"]);
        assert_eq!(m.chosen, 0);
        assert_eq!(last(&log, "a"), Some((false, 0.0)), "a is now small and silent");
        assert_eq!(last(&log, "b"), Some((false, 0.0)));
        assert_eq!(last(&log, "c"), Some((true, 1.0)), "c took the chosen slot and the sound");
        m.swap(0);
        assert_eq!(m.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"], "same slot is a no-op");
        m.swap(99);
        assert_eq!(m.panes.len(), 3, "out of range is ignored");
    }

    #[test]
    fn choosing_and_swapping_mute_the_outgoing_pane_before_enabling_the_new_one() {
        let (mut m, log) = session(&["a", "b", "c"]);
        m.choose(1);
        clear(&log);
        m.choose(0);
        assert!(pos(&log, "b", false) < pos(&log, "a", true), "b is muted before a is heard");
        assert!(pos(&log, "c", false) < pos(&log, "a", true));
        clear(&log);
        m.choose(1);
        assert!(pos(&log, "a", false) < pos(&log, "b", true), "and the other way about");
        m.choose(0);
        clear(&log);
        m.swap(2);
        assert_eq!(m.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"]);
        assert!(pos(&log, "a", false) < pos(&log, "c", true), "a is muted before c is heard");
    }

    #[test]
    fn full_then_back_restores_the_layout_focus_and_chosen_pane() {
        let (mut m, log) = session(&["a", "b", "c"]);
        m.set_layout(Arrangement::Grid);
        m.choose(1);
        m.full(2);
        assert_eq!((m.full, m.chosen), (Some(2), 2));
        assert_eq!(last(&log, "c"), Some((true, 1.0)));
        assert_eq!(last(&log, "b"), Some((false, 0.0)));
        assert!(m.back());
        assert_eq!((m.full, m.layout, m.chosen), (None, Arrangement::Grid, 1));
        assert_eq!(last(&log, "b"), Some((true, 1.0)));
        assert_eq!(last(&log, "c"), Some((false, 0.0)));
        assert!(!m.back(), "Back from the grid leaves Multiview");
        // Focus: full screen leaves the underlying big pane where it was; a swap or choice during it changes nothing.
        m.set_layout(Arrangement::Focus);
        m.choose(0);
        clear(&log);
        let before = m.placed(false, 800.0, 600.0);
        m.full(2);
        let under = m.placed(false, 800.0, 600.0);
        assert_eq!(under[0], before[0], "a stays in the big slot under the full-screen pane");
        assert_eq!(under[1], before[1]);
        assert_eq!(under[2], [0.0, 0.0, 800.0, 600.0]);
        m.swap(0);
        m.choose(1);
        assert_eq!(ids(&m), ["a", "b", "c"], "swap during full screen is ignored");
        assert_eq!((m.full, m.chosen), (Some(2), 2), "the pane in view keeps the sound");
        assert_eq!(last(&log, "c"), Some((true, 1.0)));
        assert_eq!((last(&log, "a"), last(&log, "b")), (Some((false, 0.0)), Some((false, 0.0))));
        assert_eq!(m.placed(false, 800.0, 600.0), under);
        assert!(m.back());
        assert_eq!(m.layout, Arrangement::Focus);
        assert_eq!(m.panes[m.chosen].id, "a", "Back restores the chosen pane by id");
        assert_eq!(m.placed(false, 800.0, 600.0), before, "every pane is back where it was");
        assert_eq!(last(&log, "a"), Some((true, 1.0)));
        assert_eq!(last(&log, "c"), Some((false, 0.0)));
    }

    fn ids(m: &Multiview) -> Vec<&str> { m.panes.iter().map(|p| p.id.as_str()).collect() }

    #[test]
    fn full_screen_follows_the_rules_for_every_order_of_a_few_steps() {
        #[derive(Clone, Copy, Debug)]
        enum Op { Full(usize), Swap(usize), Choose(usize), Close(usize), Back, Layout(Arrangement) }
        let mut ops = vec![Op::Back, Op::Layout(Arrangement::Grid), Op::Layout(Arrangement::Focus)];
        for i in 0..3 { ops.extend([Op::Full(i), Op::Swap(i), Op::Choose(i), Op::Close(i)]); }
        let n = ops.len();
        for code in 0..n * n * n * n {
            let seq = [ops[code % n], ops[code / n % n], ops[code / n / n % n], ops[code / n / n / n]];
            let (mut m, log) = session(&["a", "b", "c"]);
            let (mut saved, mut want_layout): (Option<(Vec<String>, Arrangement, String)>, Option<Arrangement>) = (None, None);
            for op in seq {
                let was_full = m.full.is_some();
                match op {
                    Op::Full(i) => {
                        if !was_full && i < m.panes.len() { saved = Some((ids(&m).iter().map(|s| s.to_string()).collect(), m.layout, m.panes[m.chosen].id.clone())); want_layout = None; }
                        m.full(i);
                    }
                    Op::Swap(i) => m.swap(i),
                    Op::Choose(i) => m.choose(i),
                    Op::Close(i) => { if i < m.panes.len() { saved = None; } m.close(i); }
                    Op::Layout(l) => { if was_full { want_layout = Some(l); } m.set_layout(l); }
                    Op::Back => {
                        let back = m.back();
                        assert_eq!(back, was_full, "{seq:?}: Back leaves full screen only when it is open");
                        if let (true, Some((order, layout, chosen))) = (back, saved.take()) {
                            assert_eq!(ids(&m), order, "{seq:?}: Back keeps the order");
                            assert_eq!(m.layout, want_layout.unwrap_or(layout), "{seq:?}: Back restores the layout");
                            assert_eq!(m.panes[m.chosen].id, chosen, "{seq:?}: Back restores the chosen pane");
                        }
                    }
                }
                if m.panes.is_empty() { break; }
                assert!(m.chosen < m.panes.len(), "{seq:?}");
                if let Some(f) = m.full { assert_eq!(f, m.chosen, "{seq:?}: the pane in view is the chosen one"); }
                for (i, p) in m.panes.iter().enumerate() {
                    let want = if i == m.chosen { (true, 1.0) } else { (false, 0.0) };
                    assert_eq!(last(&log, &p.id), Some(want), "{seq:?}: sound on {}", p.id);
                }
                let rs = m.placed(false, 800.0, 600.0);
                if let Some(f) = m.full { assert_eq!(rs[f], [0.0, 0.0, 800.0, 600.0], "{seq:?}: full pane fills the frame"); }
            }
        }
    }

    #[test]
    fn closing_the_last_pane_reports_true_and_closing_out_of_range_does_nothing() {
        let (mut m, _) = session(&["a", "b"]);
        m.choose(1);
        assert!(!m.close(99));
        assert_eq!(m.panes.len(), 2);
        assert!(!m.close(0));
        assert_eq!((m.panes.len(), m.chosen), (1, 0));
        assert!(m.close(0), "the last pane leaves the player");
        assert!(m.panes.is_empty() && m.chosen == 0);
        assert!(!m.close(0), "nothing left to close");
    }

    #[test]
    fn a_phone_refuses_a_third_pane_through_add_without_touching_it() {
        assert_eq!((max_panes(true), max_panes(false)), (2, 4));
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let mut phone = Multiview::new_for("s1".into(), true);
        for id in ["a", "b"] { phone.add(pane_with(id, &log)); }
        assert!(!phone.has_room());
        clear(&log);
        phone.add(pane_with("c", &log));
        assert_eq!(phone.panes.len(), 2);
        assert_eq!(phone.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!(log.lock().unwrap().is_empty(), "the refused third pane is not even given a sound command");
        let mut pc = Multiview::new_for("s1".into(), false);
        for id in ["a", "b", "c", "d"] { pc.add(pane_with(id, &log)); }
        assert_eq!(pc.panes.len(), 4);
        assert!(!pc.has_room());
        pc.add(pane_with("e", &log));
        assert_eq!(pc.panes.len(), 4);
    }

    #[test]
    fn a_rejected_or_mismatched_claim_never_reaches_the_opener_and_a_holder_is_kept() {
        let proposed = vec![
            Proposed::new("p0", Playing { title: "A".into(), media_key: "live|u|a".into(), ..Default::default() }),
            Proposed::new("p1", Playing { title: "B".into(), media_key: "live|u|b".into(), ..Default::default() }),
        ];
        let json = r#"{"accept":[{"id":"p0","k":"live|u|a","source":"login"}],
            "reject":[{"id":"p1","why":"holder","holder":{"device":"d","name":"TV","title":"Film","detail":"","paused":false,"canStop":true,"who":{},"mine":false,"art":null}}],
            "limits":[{"name":"Playlist A","allowed":1,"used":1}],"panes":1,"note":"one at a time"}"#;
        let c: Claimed = serde_json::from_str(json).unwrap();
        assert!(c.accepts("p0", "live|u|a"));
        assert!(!c.accepts("p1", "live|u|b"));
        let mut opened = Vec::new();
        let opened_ids = open_accepted(&proposed, &[], &c, |p, a| opened.push((p.id.clone(), p.item.media_key.clone(), a.source.clone())));
        let expected = vec![("p0".to_string(), "live|u|a".to_string(), "login".to_string())];
        assert_eq!(opened, expected, "only the accepted matching proposal opens");
        assert_eq!(opened_ids, vec!["p0".to_string()]);
        let r = c.rejection("p1").unwrap();
        assert_eq!((r.why.as_str(), r.holder.as_ref().unwrap().name.as_str()), ("holder", "TV"));
        assert_eq!(c.note.as_deref(), Some("one at a time"));
        let wrong: Claimed = serde_json::from_str(r#"{"accept":[{"id":"p0","k":"live|u|WRONG","source":"login"}]}"#).unwrap();
        let mut none = Vec::new();
        open_accepted(&proposed, &[], &wrong, |p, _| none.push(p.id.clone()));
        assert!(none.is_empty(), "an accepted id with another key never opens");
        let body: serde_json::Value = serde_json::from_str(&net::claim_body("s1", 4, Some("p0"), &proposed)).unwrap();
        assert_eq!(body["session"], "s1");
        assert_eq!(body["chosen"], "p0");
        assert_eq!(body["panes"][0]["k"], "live|u|a");
        assert_eq!(body["panes"][1]["k"], "live|u|b");
        assert_eq!(body["panes"][0]["live"], true);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&net::end_body("s1")).unwrap()["session"], "s1");
    }

    #[test]
    fn closing_the_full_screen_pane_restores_the_previous_layout_and_chosen_pane() {
        let (mut m, _) = session(&["a", "b", "c"]);
        m.set_layout(Arrangement::Grid);
        m.choose(1);
        m.full(2);
        assert!(!m.close(2));
        assert_eq!((m.full, m.layout, m.chosen), (None, Arrangement::Grid, 1));
        assert!(!m.back(), "already back in the grid");
        m.full(1);
        assert!(m.back());
        assert_eq!((m.full, m.layout, m.chosen), (None, Arrangement::Grid, 1));
    }

    #[test]
    fn a_low_memory_tv_gets_its_own_multiview_total_never_above_the_setting() {
        let p = prefs::Prefs { memory_split: Some((768, 256)), ..Default::default() };
        assert_eq!(multiview_total(&p, false), (768, 256));
        assert_eq!(multiview_total(&p, true), (TV_MULTIVIEW_MB, TV_MULTIVIEW_MOBILE_MB));
        assert_eq!(pane_memory(&p, 4, true), (TV_MULTIVIEW_MB / 4, TV_MULTIVIEW_MOBILE_MB / 4));
        let one = pane_prefs(&p, 1, true);
        assert_eq!((one.film_memory(false), one.film_memory(true)), (TV_MULTIVIEW_MB, TV_MULTIVIEW_MOBILE_MB),
            "even one Multiview pane stays inside the TV total");
        let small = prefs::Prefs { memory_split: Some((64, 48)), ..Default::default() };
        assert_eq!(multiview_total(&small, true), (64, 48), "a lower configured setting is never exceeded");
        let four = pane_prefs(&p, 4, true);
        assert!(4 * four.film_memory(false) <= TV_MULTIVIEW_MB, "four panes fit in the TV total");
    }

    #[test]
    fn pane_memory_divides_each_network_budget_exactly_whatever_the_platform() {
        let desktop = prefs::Prefs::default();
        let base = desktop.film_memory(false);
        let four = pane_prefs(&desktop, 4, false);
        assert_eq!(four.film_memory(false), base / 4);
        assert_eq!(four.memory_split, Some((base / 4, desktop.film_memory(true) / 4)));
        assert_eq!(pane_prefs(&desktop, 1, false), desktop, "a single pane keeps the whole budget");
        // Explicit budgets, valid on no platform in particular: Wi-Fi 768 MB, mobile data 96 MB.
        let given = prefs::Prefs { memory_split: Some((768, 96)), ..Default::default() };
        let two = pane_prefs(&given, 2, false);
        assert_eq!((two.film_memory(false), two.film_memory(true)), (384, 48), "each network divides on its own");
        assert_eq!(pane_prefs(&given, 4, false).film_memory(false), 192);
        assert_eq!(pane_prefs(&prefs::Prefs { memory_split: Some((128, 128)), ..Default::default() }, 4, false).film_memory(false), 32);
        assert_eq!(given.memory_split, Some((768, 96)), "the saved prefs are unchanged");
    }

    #[test]
    fn a_panes_packet_queues_and_film_together_stay_inside_its_share() {
        let mib = |n: u64| n << 20;
        // A whole film keeps the fixed budget, so one pane plays as before.
        for mb in [128u32, 256, 448, 768, 2048] { assert_eq!(backend::queues(mb), backend::QUEUES, "{mb}"); }
        // Four panes of the smallest setting: 32 MB each, 128 MB in all, queues included.
        let share = pane_prefs(&prefs::Prefs { memory_split: Some((128, 128)), ..Default::default() }, 4, false).film_memory(false);
        assert_eq!(share, 32);
        let (queues, film) = (backend::queues(share), backend::film_share(share));
        assert_eq!((queues, film), (mib(16), mib(16)));
        assert!(4 * (queues + film.max(mib(2))) <= mib(128), "four panes fit in 128 MB");
        for mb in [8u32, 16, 32, 48, 64, 95, 96, 128] {
            let (q, f) = (backend::queues(mb), backend::film_share(mb));
            assert_eq!(q + f, mib(mb as u64), "{mb}: nothing is counted twice or lost");
            assert!(q <= backend::QUEUES && q <= f, "{mb}: the queues never take more than the film");
        }
    }

    fn pane_of(id: &str) -> Proposed { Proposed::new(id, Playing { title: id.into(), media_key: format!("live|u|{id}"), ..Default::default() }) }

    fn accepting(ids: &[&str]) -> Claimed {
        Claimed { accepted: ids.iter().map(|i| Accepted { id: i.to_string(), k: format!("live|u|{i}"), source: "login".into() }).collect(), ..Default::default() }
    }

    fn opened_by(link: &net::Link, n: u64, proposed: &[Proposed], running: &[Proposed], claimed: &Claimed) -> Vec<String> {
        link.plan(n, proposed, running, claimed).into_iter().map(|(p, _)| p.id).collect()
    }

    #[test]
    fn a_reply_opens_only_new_accepted_panes_and_nothing_once_overtaken() {
        let link = net::Link::new();
        let (p0, p1) = (pane_of("p0"), pane_of("p1"));
        let both = [p0.clone(), p1.clone()];
        // p0 plays; adding p1 is refused: nothing opens, p0 is not opened again.
        let n = link.ask();
        assert!(opened_by(&link, n, &both, &[p0.clone()], &accepting(&["p0"])).is_empty());
        // The same claim with p1 accepted opens p1 alone.
        let n = link.ask();
        assert_eq!(opened_by(&link, n, &both, &[p0.clone()], &accepting(&["p0", "p1"])), ["p1"]);
        // The same id with another media key is another stream.
        let other = Proposed::new("p0", Playing { media_key: "live|u|else".into(), ..Default::default() });
        assert_eq!(opened_by(&link, n, &[other.clone()], &[p0.clone()], &Claimed { accepted: vec![Accepted { id: "p0".into(), k: "live|u|else".into(), source: String::new() }], ..Default::default() }), ["p0"]);
        // A later claim overtakes it: the earlier reply, accepted in full, opens nothing.
        let later = link.ask();
        assert!(opened_by(&link, n, &both, &[], &accepting(&["p0", "p1"])).is_empty(), "overtaken by a claim");
        assert_eq!(opened_by(&link, later, &[p0.clone()], &[], &accepting(&["p0", "p1"])), ["p0"], "the removed p1 never opens");
        // An end overtakes every claim before it, even though the end has no reply to open anything.
        let before_end = link.ask();
        net::end_via(&link, "s1", |_, _, _| {});
        assert!(opened_by(&link, before_end, &both, &[], &accepting(&["p0", "p1"])).is_empty(), "overtaken by an end");
    }

    type Sent = Vec<(String, String, net::Done)>;

    thread_local! { static SENT: std::cell::RefCell<Sent> = std::cell::RefCell::new(Vec::new()); }

    /// Stands in for the network: keeps the request and its way back, and answers when the test says so.
    fn held(path: &str, body: String, done: net::Done) { SENT.with(|s| s.borrow_mut().push((path.to_string(), body, done))); }

    fn paths() -> Vec<String> { SENT.with(|s| s.borrow().iter().map(|r| r.0.clone()).collect()) }

    /// The network answers the oldest held request, as its worker does: no UI is involved.
    fn answer_oldest() { let (_, _, done) = SENT.with(|s| s.borrow_mut().remove(0)); done(Ok(serde_json::json!({}))); }

    #[test]
    fn an_end_waits_for_the_claim_then_goes_from_the_network_side_even_with_no_ui() {
        SENT.with(|s| s.borrow_mut().clear());
        let link = net::Link::new();
        let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let n = link.ask();
        let (l, g) = (link.clone(), log.clone());
        // `deliver` is what a claim hands the UI; here it only notes whether the reply is still wanted.
        net::ordered(&link, held, "/api/multiview", "claim a,b".into(), move |_| g.lock().unwrap().push(format!("reply latest={}", l.is_latest(n))));
        net::end_via(&link, "s1", held);
        assert_eq!(paths(), ["/api/multiview"], "the end is not sent while the claim is out");
        answer_oldest();
        assert_eq!(*log.lock().unwrap(), ["reply latest=false"], "the end overtook the claim's reply");
        assert_eq!(paths(), ["/api/multiview/end"], "the end was sent when the claim's answer came in, with nothing from the UI");
        answer_oldest();
        net::ordered(&link, held, "/api/multiview", "next".into(), |_| {});
        assert_eq!(paths(), ["/api/multiview"], "a drained line starts the next write at once");
    }

    #[test]
    fn each_window_has_its_own_line_and_writes_keep_their_order() {
        SENT.with(|s| s.borrow_mut().clear());
        let (one, two) = (net::Link::new(), net::Link::new());
        for name in ["/a", "/b", "/c"] { net::ordered(&one, held, name, String::new(), |_| {}); }
        assert_eq!(paths(), ["/a"], "one at a time");
        net::ordered(&two, held, "/other", String::new(), |_| {});
        assert_eq!(paths(), ["/a", "/other"], "a busy line of another window holds nothing back");
        answer_oldest();
        assert_eq!(paths(), ["/other", "/b"]);
        answer_oldest();
        answer_oldest();
        assert_eq!(paths(), ["/c"]);
    }
}
