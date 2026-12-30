//! The app's Multiview session: several streams at once, their rectangles on screen and which one has the sound.
//! The session lives in memory only; core keeps the matching in-memory claims (rust/core/src/multiview.rs), and the
//! app asks it before opening anything. Nothing here starts a backend: J8 opens accepted panes through `backend`.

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
            let (left, right) = edge(w, 0, 2);
            let (top, bottom) = edge(h, 0, 2);
            let cells = [[0.0, 0.0, left, top], [left, 0.0, right, top], [0.0, top, left, bottom], [left, top, right, bottom]];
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
        Multiview { session, panes: Vec::new(), chosen: 0, layout: Arrangement::Focus, full: None, note: None, before_full: None, volume: 1.0, phone }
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

    /// Makes pane `n` the audible one. Out-of-range is ignored.
    pub fn choose(&mut self, n: usize) {
        if n >= self.panes.len() { return; }
        self.chosen = n;
        self.apply_sound();
    }

    /// Sets the user's volume on the chosen pane (and zero on the rest).
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = if volume.is_finite() { volume.max(0.0) } else { 1.0 };
        self.apply_sound();
    }

    /// Swaps the focused pane `n` with the chosen/big slot. The chosen slot keeps the sound and now holds pane `n`.
    pub fn swap(&mut self, n: usize) {
        if n >= self.panes.len() || self.chosen >= self.panes.len() || n == self.chosen { return; }
        let full = self.full.and_then(|f| self.panes.get(f)).map(|p| p.id.clone());
        self.panes.swap(n, self.chosen);
        if let Some(id) = full { self.full = self.panes.iter().position(|p| p.id == id); }
        self.apply_sound();
    }

    pub fn set_layout(&mut self, layout: Arrangement) { self.layout = layout; }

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

/// Prefs for one of `panes` streams: film memory is shared between them and each network's budget is divided
/// separately. The exact per-pane share goes in `memory_split`, so shares below the Settings minimum work too.
pub fn pane_prefs(prefs: &prefs::Prefs, panes: usize, _mobile: bool) -> prefs::Prefs {
    let mut p = prefs.clone();
    if panes <= 1 { return p; }
    let base = prefs.memory_split.unwrap_or_else(|| (prefs.film_memory(false), prefs.film_memory(true)));
    let n = panes.max(1) as u32;
    p.memory_split = Some(((base.0 / n).max(1), (base.1 / n).max(1)));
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
/// opened. A rejected, missing or key-mismatched proposal never reaches the opener.
pub fn open_accepted(proposed: &[Proposed], claimed: &Claimed, mut open: impl FnMut(&Proposed, &Accepted)) -> Vec<String> {
    let mut opened = Vec::new();
    for p in proposed {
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
    use std::sync::Mutex;

    pub(super) type Job = Box<dyn FnOnce() + Send>;

    /// Claims and ends run one at a time in the order asked, so a delayed removal or end cannot be overtaken.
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

    static WRITES: Mutex<Sequence> = Mutex::new(Sequence::new());

    fn submit(job: Job) {
        let next = WRITES.lock().unwrap_or_else(|e| e.into_inner()).push(job);
        if let Some(job) = next { job(); }
    }

    fn finished() {
        let next = WRITES.lock().unwrap_or_else(|e| e.into_inner()).finish();
        if let Some(job) = next { job(); }
    }

    /// Sends one ordered POST; `apply` runs on the UI thread after the answer, then the next write starts.
    fn ordered(handle: &AppHandle<crate::State>, path: &'static str, body: String,
        apply: impl FnOnce(&mut crate::State, Result<serde_json::Value, String>, &mut Tx) + Send + 'static) {
        let handle = handle.clone();
        submit(Box::new(move || {
            crate::net::post_then(&handle, path, body, move |s, result, tx| {
                apply(s, result, tx);
                finished();
            });
        }));
    }

    /// GET `/api/multiview?max=N`; reads cached accounts and local rows, asking no provider.
    pub fn capacity(handle: &AppHandle<crate::State>, max: usize,
        apply: impl FnOnce(&mut crate::State, Result<Capacity, String>, &mut Tx) + Send + 'static) {
        let max = max.clamp(1, max_panes(false));
        crate::net::get(handle, &format!("/api/multiview?max={max}"), apply);
    }

    /// POST `/api/multiview` with the proposed panes, ordered across changes; `apply` gets the decoded claim answer.
    pub fn claim(handle: &AppHandle<crate::State>, max: usize, session: &str, chosen: Option<&str>, proposed: &[Proposed],
        apply: impl FnOnce(&mut crate::State, Result<Claimed, String>, &mut Tx) + Send + 'static) {
        let body = claim_body(session, max, chosen, proposed);
        ordered(handle, "/api/multiview", body, move |s, result, tx| {
            let result = result.and_then(|v| serde_json::from_value::<Claimed>(v).map_err(|e| e.to_string()));
            apply(s, result, tx);
        });
    }

    /// POST `/api/multiview`, then call `open` only for proposals accepted with their same id and media key.
    pub fn claim_open(handle: &AppHandle<crate::State>, max: usize, session: &str, chosen: Option<&str>, proposed: Vec<Proposed>,
        mut open: impl FnMut(&mut crate::State, &Proposed, &Accepted) + Send + 'static,
        apply: impl FnOnce(&mut crate::State, Result<Claimed, String>, &mut Tx) + Send + 'static) {
        let body = claim_body(session, max, chosen, &proposed);
        ordered(handle, "/api/multiview", body, move |s, result, tx| {
            let result = result.and_then(|v| serde_json::from_value::<Claimed>(v).map_err(|e| e.to_string()));
            if let Ok(c) = &result { open_accepted(&proposed, c, |p, a| open(s, p, a)); }
            apply(s, result, tx);
        });
    }

    /// POST `/api/multiview/end`: release this session's claims, after every earlier write has finished.
    pub fn end(handle: &AppHandle<crate::State>, session: &str) {
        ordered(handle, "/api/multiview/end", end_body(session), |_, _, _| {});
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
        log.lock().unwrap().iter().position(|e| e.0 == id && e.1 == on).unwrap_or_else(|| panic!("no {id}={on} in {:?}", *log.lock().unwrap()))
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
        // Focus: full screen leaves the underlying big pane where it was, even across a swap; Back returns to a by id.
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
        assert_eq!(m.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"]);
        assert_eq!(m.full, Some(0), "full screen follows its pane");
        assert!(m.back());
        assert_eq!(m.layout, Arrangement::Focus);
        assert_eq!(m.panes[m.chosen].id, "a", "Back restores the chosen pane by id");
        assert_eq!(m.placed(false, 800.0, 600.0)[m.chosen], before[0], "a is back in the big slot");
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
        let opened_ids = open_accepted(&proposed, &c, |p, a| opened.push((p.id.clone(), p.item.media_key.clone(), a.source.clone())));
        assert_eq!(opened, vec![("p0".into(), "live|u|a".into(), "login".into())], "only the accepted matching proposal opens");
        assert_eq!(opened_ids, vec!["p0".to_string()]);
        let r = c.rejection("p1").unwrap();
        assert_eq!((r.why.as_str(), r.holder.as_ref().unwrap().name.as_str()), ("holder", "TV"));
        assert_eq!(c.note.as_deref(), Some("one at a time"));
        let wrong: Claimed = serde_json::from_str(r#"{"accept":[{"id":"p0","k":"live|u|WRONG","source":"login"}]}"#).unwrap();
        let mut none = Vec::new();
        open_accepted(&proposed, &wrong, |p, _| none.push(p.id.clone()));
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
    fn pane_memory_divides_each_network_budget_exactly_even_below_the_settings_minimum() {
        let desktop = prefs::Prefs::default();
        let base = desktop.film_memory(false);
        let four = pane_prefs(&desktop, 4, false);
        assert_eq!(four.film_memory(false), base / 4);
        assert_eq!(four.memory_split, Some((base / 4, desktop.film_memory(true) / 4)));
        assert_eq!(pane_prefs(&desktop, 1, false), desktop, "a single pane keeps the whole budget");
        let small = prefs::Prefs { memory: 128, ..Default::default() };
        assert_eq!(small.film_memory(false), 128);
        assert_eq!(pane_prefs(&small, 4, false).film_memory(false), 32, "an exact share below the 128 MB minimum");
        let phone = prefs::Prefs { memory: 768, memory_mobile: 96, ..Default::default() };
        let two = pane_prefs(&phone, 2, false);
        assert_eq!(two.memory_split, Some((phone.film_memory(false) / 2, phone.film_memory(true) / 2)));
        assert_eq!(two.film_memory(false), 384);
        assert_eq!(two.film_memory(true), phone.film_memory(true) / 2, "mobile data keeps its own divided budget");
        assert!(phone.memory_split.is_none(), "the saved prefs are unchanged");
    }

    fn push(q: &mut net::Sequence, name: &'static str, log: &Arc<Mutex<Vec<&'static str>>>) -> bool {
        let l = log.clone();
        match q.push(Box::new(move || l.lock().unwrap().push(name))) {
            Some(job) => { job(); true }
            None => false,
        }
    }

    fn run_next(q: &mut net::Sequence) { if let Some(job) = q.finish() { job(); } }

    #[test]
    fn session_writes_wait_for_the_previous_request_to_finish() {
        let log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let mut q = net::Sequence::new();
        assert!(push(&mut q, "claim s1 a,b", &log), "the first write starts");
        assert!(!push(&mut q, "claim s1 a", &log), "the removal waits while the first is delayed");
        assert!(!push(&mut q, "end s1", &log), "the end waits behind the removal");
        assert_eq!(*log.lock().unwrap(), ["claim s1 a,b"]);
        run_next(&mut q);
        assert_eq!(*log.lock().unwrap(), ["claim s1 a,b", "claim s1 a"], "only completion starts the removal");
        run_next(&mut q);
        assert_eq!(*log.lock().unwrap(), ["claim s1 a,b", "claim s1 a", "end s1"], "only completion starts the end");
        run_next(&mut q);
        assert!(push(&mut q, "claim s2 c", &log), "after the queue drains a new session writes at once");
        assert_eq!(log.lock().unwrap().last(), Some(&"claim s2 c"));
    }
}
